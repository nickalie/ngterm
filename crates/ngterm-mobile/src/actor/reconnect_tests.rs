//! Reconnect and lifecycle on the actor, on tokio's paused clock: a lost connection retried on `retry_delay`,
//! `network_changed` retrying at once, the attached sessions' streams kept across the loss on their own backoff and
//! retried at once when the machine is back, a refusal ending the retries, and suspend/resume.

use std::time::Duration;

use ngterm_core::remote::origin::{self, OriginShell};
use ngterm_core::remote::ssh::{present_tail, tree_tail};
use tokio::sync::oneshot;

use super::Command;
use super::presentation_tests::{Actor, SESSION, deliver, listing, local, machine, received, settle};
use crate::api::{MachineState, MobileError, MobileEvent};
use crate::pane::PaneRef;
use crate::presentation::{CONNECTION_DOWN, StreamState};
use crate::transport::ChannelPeer;
use crate::transport::fake::Script;
use crate::transport::russh::CONNECTION_LOST;

const OTHER: &str = "00000000-0000-0000-0000-0000000000B2";

/// The machine states reported among `events`.
fn machine_states(events: &[MobileEvent]) -> Vec<MachineState> {
    events
        .iter()
        .filter_map(|event| match event {
            MobileEvent::MachineState { state, .. } => Some(state.clone()),
            _ => None,
        })
        .collect()
}

/// `session_id`'s stream states among `events`.
fn stream_states(events: &[MobileEvent], session_id: &str) -> Vec<StreamState> {
    events
        .iter()
        .filter_map(|event| match event {
            MobileEvent::SessionConnection {
                session_id: id, state, ..
            } if id == session_id => Some(state.clone()),
            _ => None,
        })
        .collect()
}

fn reconnecting(next_in_ms: u64) -> MachineState {
    MachineState::Reconnecting { next_in_ms }
}

fn failed(reason: &str) -> StreamState {
    StreamState::Failed {
        reason: reason.to_owned(),
    }
}

/// Advances the paused clock by `millis` and lets the actor run what came due.
async fn advance(millis: u64) {
    tokio::time::sleep(Duration::from_millis(millis)).await;
    settle().await;
}

/// A listing of two sessions, both speaking the presentation stream.
fn two_sessions() -> Script {
    let session = |id: &str| {
        serde_json::json!({
            "id": id, "name": id, "windowID": "w1", "windowName": "main", "workspaceID": "ws1",
            "workspaceName": "work", "cwd": "/repo", "panes": [],
        })
    };
    let remote = serde_json::json!({
        "endpoint": {"executable": "/ngterm-session", "socketDirectory": "/tmp/ngterm-live-x"},
        "sessions": [session(SESSION), session(OTHER)],
        "presentation": 1,
    });
    Script::ok(&serde_json::json!({"ok": true, "result": {"remote": remote}}).to_string())
}

async fn attach(actor: &Actor, session_id: &str) {
    let (reply, answer) = oneshot::channel();
    actor.post(Command::AttachSession {
        machine_id: "m1".to_owned(),
        session_id: session_id.to_owned(),
        reply,
    });
    answer.await.unwrap().unwrap();
}

/// The commands of the channels opened since the last call.
fn opened(actor: &Actor) -> Vec<String> {
    actor
        .transport
        .take_opened()
        .into_iter()
        .map(|opened| opened.command)
        .collect()
}

/// A connected actor with both sessions attached and their streams up, every event taken, and the streams' channels
/// (kept open: a peer dropped ends its channel).
async fn attached_both() -> (Actor, Vec<ChannelPeer>) {
    let actor = Actor::start();
    actor.transport.script(
        &tree_tail(ngterm_core::remote::origin::OriginShell::Posix),
        two_sessions(),
    );
    actor.connect().await;
    actor.list().await;
    attach(&actor, SESSION).await;
    attach(&actor, OTHER).await;
    settle().await;
    let mut peers = Vec::new();
    for opened in actor.transport.take_opened() {
        deliver(&opened.peer, Vec::new()).await;
        peers.push(opened.peer);
    }
    actor.sink.take();
    (actor, peers)
}

/// A connected actor whose machine turned out to be Windows on its first listing, with [`SESSION`] attached.
async fn on_a_windows_machine() -> Actor {
    let actor = Actor::start();
    actor.transport.script(
        &tree_tail(OriginShell::Posix),
        Script::failing(1, "\'\'\' is not recognized as an internal or external command,\r\n"),
    );
    actor
        .transport
        .script(origin::WINDOWS_PROBE, Script::ok("%OS%Windows_NT\r\n"));
    actor.transport.script(&tree_tail(OriginShell::Windows), two_sessions());
    actor.connect().await;
    actor.list().await;
    attach(&actor, SESSION).await;
    settle().await;
    assert_eq!(opened(&actor), [present_tail(OriginShell::Windows, SESSION).unwrap()]);
    actor
}

/// Attaching [`OTHER`] builds its stream's command from what the connection knows of its machine now.
async fn other_stream_is_the_windows_form(actor: &Actor) {
    attach(actor, OTHER).await;
    settle().await;
    let wanted = present_tail(OriginShell::Windows, OTHER).unwrap();
    assert!(opened(actor).contains(&wanted), "{wanted}");
}

#[test]
fn a_lost_connection_keeps_what_the_machine_turned_out_to_be() {
    local(async {
        let actor = on_a_windows_machine().await;
        actor.transport.drop_connections("m1");
        settle().await;
        advance(1000).await;
        settle().await;
        assert_eq!(actor.transport.connects().len(), 2, "reconnected");
        opened(&actor);
        other_stream_is_the_windows_form(&actor).await;
    });
}

#[test]
fn a_suspend_keeps_what_the_machine_turned_out_to_be() {
    local(async {
        let actor = on_a_windows_machine().await;
        actor.post(Command::Suspend);
        settle().await;
        actor.post(Command::Resume);
        settle().await;
        assert_eq!(actor.transport.connects().len(), 2, "reconnected");
        opened(&actor);
        other_stream_is_the_windows_form(&actor).await;
    });
}

#[test]
fn a_disconnected_machine_is_learned_again() {
    local(async {
        let actor = on_a_windows_machine().await;
        // the loss records what it was; the disconnect is what clears that
        actor.transport.drop_connections("m1");
        settle().await;
        advance(1000).await;
        settle().await;
        actor.post(Command::Disconnect {
            machine_id: "m1".to_owned(),
        });
        settle().await;
        // the same entry is a Unix machine now
        actor.transport.script(&tree_tail(OriginShell::Posix), two_sessions());
        let before = actor.transport.execs().len();
        actor.connect().await;
        actor.list().await;
        assert_eq!(
            actor.transport.execs()[before].command,
            tree_tail(OriginShell::Posix),
            "the first listing is in the POSIX form again"
        );
    });
}

/// A Windows machine's connection is lost and its reconnect refused for good: nothing of it is left but what it
/// turned out to be.
async fn windows_machine_refused_after_a_loss() -> Actor {
    let actor = on_a_windows_machine().await;
    actor.transport.refuse_for_good("box", "the host key changed");
    actor.transport.drop_connections("m1");
    settle().await;
    advance(1000).await;
    settle().await;
    actor.transport.accept("box");
    actor
}

/// The form of the first listing after `actor` connects `machine` and lists it.
async fn first_listing_after_connecting(actor: &Actor, machine: crate::api::Machine) -> String {
    let before = actor.transport.execs().len();
    let (reply, answer) = oneshot::channel();
    actor.post(Command::Connect { machine, reply });
    answer.await.unwrap().unwrap();
    actor.list().await;
    let tails = [tree_tail(OriginShell::Posix), tree_tail(OriginShell::Windows)];
    // a stream kept across the refusal may restart first
    actor.transport.execs()[before..]
        .iter()
        .map(|exec| exec.command.clone())
        .find(|command| tails.contains(command))
        .expect("the listing ran")
}

#[test]
fn a_refused_machine_edited_to_reach_another_is_learned_again() {
    local(async {
        let actor = windows_machine_refused_after_a_loss().await;
        actor.transport.script(&tree_tail(OriginShell::Posix), two_sessions());
        let edited = crate::api::Machine {
            host: "unix".to_owned(),
            ..machine()
        };
        assert_eq!(
            first_listing_after_connecting(&actor, edited).await,
            tree_tail(OriginShell::Posix)
        );
    });
}

#[test]
fn a_refused_machine_retried_unedited_keeps_what_it_turned_out_to_be() {
    local(async {
        let actor = windows_machine_refused_after_a_loss().await;
        assert_eq!(
            first_listing_after_connecting(&actor, machine()).await,
            tree_tail(OriginShell::Windows)
        );
    });
}

#[test]
fn a_lost_connection_is_retried_on_retry_delay() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.sink.take();
        actor.transport.refuse("box", "no route to host");

        actor.transport.drop_connections("m1");
        settle().await;
        assert_eq!(machine_states(&actor.sink.take()), [reconnecting(1000)]);
        assert_eq!(actor.transport.connects().len(), 1, "it waits before the first retry");

        advance(999).await;
        assert_eq!(actor.transport.connects().len(), 1);
        advance(1).await;
        assert_eq!(actor.transport.connects().len(), 2, "retried after a second");
        assert_eq!(machine_states(&actor.sink.take()), [reconnecting(2000)]);

        advance(2000).await;
        assert_eq!(actor.transport.connects().len(), 3);
        assert_eq!(machine_states(&actor.sink.take()), [reconnecting(4000)]);

        actor.transport.accept("box");
        advance(3999).await;
        assert!(actor.sink.take().is_empty());
        advance(1).await;
        assert_eq!(actor.transport.connects().len(), 4);
        assert_eq!(machine_states(&actor.sink.take()), [MachineState::Connected]);

        // Connected again, it is watched again.
        actor.transport.drop_connections("m1");
        settle().await;
        assert_eq!(machine_states(&actor.sink.take()), [reconnecting(1000)]);
    });
}

#[test]
fn network_changed_retries_at_once_and_starts_the_backoff_over() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.transport.refuse("box", "no route to host");
        actor.transport.drop_connections("m1");
        advance(1000).await;
        advance(2000).await;
        actor.sink.take();
        assert_eq!(actor.transport.connects().len(), 3, "now waiting four seconds");

        actor.post(Command::NetworkChanged);
        settle().await;
        assert_eq!(actor.transport.connects().len(), 4, "retried at once");
        assert_eq!(
            machine_states(&actor.sink.take()),
            [reconnecting(0), reconnecting(1000)]
        );

        actor.transport.accept("box");
        actor.post(Command::NetworkChanged);
        settle().await;
        assert_eq!(
            machine_states(&actor.sink.take()),
            [reconnecting(0), MachineState::Connected]
        );

        // Nothing waits to reconnect any more: a network change does nothing.
        actor.post(Command::NetworkChanged);
        settle().await;
        assert_eq!(actor.transport.connects().len(), 5);
        assert!(actor.sink.take().is_empty());
    });
}

#[test]
fn a_pane_retry_retries_its_machine_waiting_to_reconnect_at_once() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.transport.refuse("box", "no route to host");
        actor.transport.drop_connections("m1");
        advance(1000).await;
        actor.sink.take();
        assert_eq!(actor.transport.connects().len(), 2, "now waiting two seconds");

        actor.post(Command::RetryPane(PaneRef {
            machine_id: "m1".to_owned(),
            session_id: "s1".to_owned(),
            pane_id: "not-a-pane".to_owned(),
        }));
        settle().await;
        assert_eq!(actor.transport.connects().len(), 3, "retried at once");

        // A machine that is not waiting is left alone.
        actor.post(Command::RetryPane(PaneRef {
            machine_id: "m2".to_owned(),
            session_id: "s1".to_owned(),
            pane_id: "not-a-pane".to_owned(),
        }));
        settle().await;
        assert_eq!(actor.transport.connects().len(), 3);
    });
}

#[test]
fn a_connect_of_a_machine_waiting_to_reconnect_retries_at_once_and_is_answered() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.transport.drop_connections("m1");
        settle().await;
        actor.sink.take();

        actor.connect().await;
        assert_eq!(actor.transport.connects().len(), 2);
        assert_eq!(
            machine_states(&actor.sink.take()),
            [reconnecting(0), MachineState::Connected]
        );
    });
}

#[test]
fn a_disconnect_ends_the_retries_and_the_streams() {
    local(async {
        let (actor, _peers) = attached_both().await;
        actor.transport.refuse("box", "no route to host");
        actor.transport.drop_connections("m1");
        settle().await;

        actor.post(Command::Disconnect {
            machine_id: "m1".to_owned(),
        });
        settle().await;
        actor.sink.take();
        advance(60_000).await;
        assert_eq!(actor.transport.connects().len(), 1, "no retry after the disconnect");
        assert!(actor.sink.take().is_empty(), "and no stream retries either");
    });
}

#[test]
fn while_the_connection_is_down_links_close_at_once_and_each_stream_keeps_its_own_backoff() {
    local(async {
        let (actor, _peers) = attached_both().await;
        actor.transport.refuse("box", "no route to host");

        actor.transport.drop_connections("m1");
        settle().await;
        let events = actor.sink.take();
        assert_eq!(stream_states(&events, SESSION), [failed(CONNECTION_LOST)]);
        assert_eq!(stream_states(&events, OTHER), [failed(CONNECTION_LOST)]);

        // The streams' retries run on the actor's tick: a second after the loss, then two, then four.
        let retried = [StreamState::Connecting, failed(CONNECTION_DOWN)];
        advance(1500).await;
        assert_eq!(stream_states(&actor.sink.take(), SESSION), retried);
        advance(1000).await;
        assert!(stream_states(&actor.sink.take(), SESSION).is_empty());
        advance(1000).await;
        assert_eq!(stream_states(&actor.sink.take(), SESSION), retried);

        // The machine's own retry, sped up by a network change, leaves the streams' backoff alone.
        actor.post(Command::NetworkChanged);
        advance(900).await;
        let events = actor.sink.take();
        assert_eq!(machine_states(&events), [reconnecting(0), reconnecting(1000)]);
        assert!(stream_states(&events, SESSION).is_empty());
        advance(2000).await;
        assert!(stream_states(&actor.sink.take(), SESSION).is_empty());
        advance(1000).await;
        let events = actor.sink.take();
        assert_eq!(stream_states(&events, SESSION), retried);
        assert_eq!(stream_states(&events, OTHER), retried);

        assert!(opened(&actor).is_empty(), "no channel opens while the machine is down");
    });
}

#[test]
fn on_reconnect_every_stream_retries_at_once() {
    local(async {
        let (actor, _peers) = attached_both().await;
        actor.transport.refuse("box", "no route to host");
        actor.transport.drop_connections("m1");
        // The streams' last retries were at 1, 3, 7 and 15 seconds: the next is sixteen seconds off.
        advance(15_500).await;
        actor.sink.take();

        actor.transport.accept("box");
        actor.post(Command::NetworkChanged);
        settle().await;

        let events = actor.sink.take();
        assert_eq!(machine_states(&events), [reconnecting(0), MachineState::Connected]);
        assert_eq!(stream_states(&events, SESSION), [StreamState::Connecting]);
        assert_eq!(stream_states(&events, OTHER), [StreamState::Connecting]);
        let tail = |id: &str| present_tail(ngterm_core::remote::origin::OriginShell::Posix, id).unwrap();
        let mut commands = opened(&actor);
        commands.sort();
        let mut expected = vec![tail(SESSION), tail(OTHER)];
        expected.sort();
        assert_eq!(commands, expected, "both streams reopen on the new connection");
    });
}

#[test]
fn suspend_closes_quietly_and_resume_reattaches_everything() {
    local(async {
        let actor = Actor::start();
        actor.transport.script(
            &tree_tail(ngterm_core::remote::origin::OriginShell::Posix),
            listing(Some(1)),
        );
        actor.connect().await;
        actor.list().await;
        actor.attach().await.unwrap();
        let mut peer = actor.stream().await;
        deliver(&peer, Vec::new()).await;
        received(&mut peer).await;
        actor.sink.take();

        actor.post(Command::Suspend);
        settle().await;
        assert!(received(&mut peer).await.1, "the stream is closed");
        assert_eq!(actor.transport.closed(), ["m1"], "and the connection");
        assert!(actor.sink.take().is_empty(), "with no state reported");
        advance(600_000).await;
        assert!(actor.sink.take().is_empty(), "nothing retries while suspended");
        assert_eq!(actor.transport.connects().len(), 1);

        actor.post(Command::Resume);
        settle().await;
        let events = actor.sink.take();
        assert_eq!(machine_states(&events), [reconnecting(0), MachineState::Connected]);
        assert_eq!(stream_states(&events, SESSION), [StreamState::Connecting]);
        let peer = actor.stream().await;
        deliver(&peer, Vec::new()).await;
        assert_eq!(actor.sink.states(), [StreamState::Connected]);
    });
}

#[test]
fn suspend_cancels_a_connect_in_flight_and_resume_connects_it() {
    local(async {
        let actor = Actor::start();
        actor.transport.hold("box");
        let (reply, answer) = oneshot::channel();
        actor.post(Command::Connect {
            machine: machine(),
            reply,
        });
        settle().await;

        actor.post(Command::Suspend);
        assert_eq!(answer.await.unwrap(), Err(MobileError::Cancelled));
        actor.transport.release("box");
        settle().await;
        assert!(actor.sink.take().is_empty());

        actor.post(Command::Resume);
        settle().await;
        assert_eq!(
            machine_states(&actor.sink.take()),
            [MachineState::Connected],
            "connected again as the first connect it was"
        );
    });
}

/// Suspends `actor` while a first connect of `box` is held, and makes `box` refuse connects from then on.
async fn suspend_a_first_connect(actor: &Actor) {
    actor.transport.hold("box");
    let (reply, answer) = oneshot::channel();
    actor.post(Command::Connect {
        machine: machine(),
        reply,
    });
    settle().await;
    actor.post(Command::Suspend);
    assert_eq!(answer.await.unwrap(), Err(MobileError::Cancelled));
    actor.transport.release("box");
    actor.transport.refuse("box", "no route to host");
    settle().await;
}

fn unreachable(reason: &str) -> MachineState {
    MachineState::Unreachable {
        reason: reason.to_owned(),
    }
}

#[test]
fn a_first_connect_cancelled_by_suspend_fails_for_good_on_resume() {
    local(async {
        let actor = Actor::start();
        suspend_a_first_connect(&actor).await;

        actor.post(Command::Resume);
        settle().await;
        assert_eq!(machine_states(&actor.sink.take()), [unreachable("no route to host")]);
        advance(600_000).await;
        assert!(actor.sink.take().is_empty(), "and is not retried");
        assert_eq!(actor.transport.connects().len(), 2);
    });
}

#[test]
fn a_connect_of_a_machine_set_aside_before_its_first_connect_fails_for_good() {
    local(async {
        let actor = Actor::start();
        suspend_a_first_connect(&actor).await;

        let (reply, answer) = oneshot::channel();
        actor.post(Command::Connect {
            machine: machine(),
            reply,
        });
        assert_eq!(
            answer.await.unwrap(),
            Err(MobileError::Unreachable {
                reason: "no route to host".to_owned()
            })
        );
        assert_eq!(machine_states(&actor.sink.take()), [unreachable("no route to host")]);
        advance(600_000).await;
        assert_eq!(actor.transport.connects().len(), 2, "not retried");
    });
}

#[test]
fn a_reconnect_refused_for_good_stops_as_unreachable() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.sink.take();
        actor.transport.refuse_for_good("box", "the host key changed");

        actor.transport.drop_connections("m1");
        advance(1000).await;
        assert_eq!(
            machine_states(&actor.sink.take()),
            [reconnecting(1000), unreachable("the host key changed")]
        );
        advance(600_000).await;
        assert!(actor.sink.take().is_empty(), "no retry after the refusal");
        assert_eq!(actor.transport.connects().len(), 2);
    });
}

#[test]
fn a_resume_refused_for_good_stops_as_unreachable() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.post(Command::Suspend);
        actor.transport.refuse_for_good("box", "the host key changed");
        actor.post(Command::Resume);
        settle().await;
        assert_eq!(
            machine_states(&actor.sink.take()),
            [
                MachineState::Connected,
                reconnecting(0),
                unreachable("the host key changed")
            ]
        );
    });
}

#[test]
fn a_failed_resume_keeps_reconnecting() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.post(Command::Suspend);
        actor.transport.refuse("box", "no route to host");
        actor.post(Command::Resume);
        settle().await;
        assert_eq!(
            machine_states(&actor.sink.take()),
            [MachineState::Connected, reconnecting(0), reconnecting(1000)]
        );
    });
}

#[test]
fn a_disconnect_while_suspended_forgets_the_machine() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.post(Command::Suspend);
        actor.post(Command::Disconnect {
            machine_id: "m1".to_owned(),
        });
        actor.post(Command::Resume);
        settle().await;
        assert_eq!(machine_states(&actor.sink.take()), [MachineState::Connected]);
        assert_eq!(actor.transport.connects().len(), 1);
    });
}

fn use_key(actor: &Actor, key_id: &str) {
    actor.post(Command::UseKey {
        machine_id: "m1".to_owned(),
        key_id: key_id.to_owned(),
    });
}

#[test]
fn a_key_switch_keeps_the_connection_and_the_reconnect_signs_in_with_it() {
    local(async {
        let actor = Actor::start();
        actor.transport.script(
            &tree_tail(ngterm_core::remote::origin::OriginShell::Posix),
            listing(Some(1)),
        );
        actor.connect().await;
        actor.list().await;
        actor.attach().await.unwrap();
        let peer = actor.stream().await;
        deliver(&peer, Vec::new()).await;
        actor.sink.take();

        use_key(&actor, "new");
        settle().await;
        assert!(actor.transport.closed().is_empty(), "the connection stays");
        assert!(actor.sink.take().is_empty(), "and its stream");

        actor.transport.drop_connections("m1");
        advance(1000).await;
        assert_eq!(
            actor.transport.keys(),
            ["key", "new"],
            "the reconnect signs in with the new key"
        );
        assert_eq!(
            machine_states(&actor.sink.take()),
            [reconnecting(1000), MachineState::Connected]
        );

        // The record now carries the new key: a connect with it is no edit.
        let (reply, answer) = oneshot::channel();
        let machine = crate::api::Machine {
            key_id: "new".to_owned(),
            ..machine()
        };
        actor.post(Command::Connect { machine, reply });
        answer.await.unwrap().unwrap();
        assert!(actor.transport.closed().is_empty());
        assert_eq!(actor.transport.connects().len(), 2);
    });
}

#[test]
fn a_key_switch_reaches_a_reconnect_waiting_out_its_delay() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.transport.drop_connections("m1");
        settle().await;

        use_key(&actor, "new");
        advance(1000).await;
        assert_eq!(actor.transport.keys(), ["key", "new"]);
    });
}

#[test]
fn a_key_switch_reaches_a_machine_set_aside_by_suspend() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.post(Command::Suspend);
        settle().await;

        use_key(&actor, "new");
        actor.post(Command::Resume);
        settle().await;
        assert_eq!(actor.transport.keys(), ["key", "new"]);
    });
}

/// Posts a connect of the test machine with its own connect timeout `seconds`; the receiver gets its answer.
fn connect_with_timeout(actor: &Actor, seconds: u32) -> oneshot::Receiver<Result<(), MobileError>> {
    let (reply, answer) = oneshot::channel();
    let machine = crate::api::Machine {
        connect_timeout_secs: Some(seconds),
        ..machine()
    };
    actor.post(Command::Connect { machine, reply });
    answer
}

#[test]
fn a_timeout_edit_keeps_the_connection_and_the_reconnect_takes_it() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.sink.take();

        connect_with_timeout(&actor, 40).await.unwrap().unwrap();
        assert!(actor.transport.closed().is_empty(), "the connection stays");
        assert!(actor.sink.take().is_empty(), "and its state");

        actor.transport.drop_connections("m1");
        advance(1000).await;
        assert_eq!(
            actor.transport.timeouts(),
            [None, Some(40)],
            "the reconnect takes the new timeout"
        );
    });
}

#[test]
fn a_timeout_edit_reaches_a_reconnect_waiting_out_its_delay() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.transport.drop_connections("m1");
        settle().await;

        connect_with_timeout(&actor, 40).await.unwrap().unwrap();
        assert_eq!(actor.transport.timeouts(), [None, Some(40)]);
    });
}

#[test]
fn a_timeout_edit_reaches_a_retry_after_a_failed_reconnect() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        actor.transport.hold("box");
        actor.transport.refuse("box", "no route to host");
        actor.transport.drop_connections("m1");
        advance(1000).await;
        assert_eq!(actor.transport.timeouts(), [None, None], "a reconnect is in flight");

        let edit = connect_with_timeout(&actor, 40);
        actor.transport.release("box");
        settle().await;
        actor.transport.accept("box");
        advance(2000).await;
        edit.await.unwrap().unwrap_err();
        assert_eq!(actor.transport.timeouts(), [None, None, Some(40)]);
    });
}

#[test]
fn a_timeout_edit_reaches_the_resume_after_a_suspend() {
    local(async {
        let actor = Actor::start();
        actor.connect().await;
        connect_with_timeout(&actor, 40).await.unwrap().unwrap();

        actor.post(Command::Suspend);
        settle().await;
        actor.post(Command::Resume);
        settle().await;
        assert_eq!(
            actor.transport.timeouts(),
            [None, Some(40)],
            "the resume takes the new timeout"
        );
    });
}
