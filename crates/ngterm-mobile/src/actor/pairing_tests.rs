//! A pairing on the actor (upstream's `PairingTests.swift`), with scripted logins and a played `phone redeem`. The
//! actor's loop runs on the test's own `LocalSet` with tokio's paused clock.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::Command;
use super::presentation_tests::{Actor, local, settle};
use crate::api::{Machine, MobileError, MobileEvent};
use crate::applog::tests::Captured;
use crate::keys;
use crate::pairing::tests::{LISTED, code, request};
use crate::pairing::{PairingOutcome, PairingRequest, PairingStep, REDEEM};
use crate::transport::{ChannelEnd, ChannelInput, ChannelPeer, LoginError, LoginKey};

type Answer = oneshot::Receiver<Result<PairingOutcome, MobileError>>;

fn actor() -> Actor {
    let actor = Actor::start();
    actor
        .transport
        .hold_key("key", &keys::generate("a phone").unwrap().authorized_key);
    actor
}

fn pair(actor: &Actor, request: PairingRequest) -> Answer {
    let (reply, answer) = oneshot::channel();
    actor.post(Command::Pair { request, reply });
    answer
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "one of the scripted answers, beside the refusals"
)]
fn verified() -> Result<String, LoginError> {
    Ok(LISTED.to_owned())
}

fn refused() -> Result<String, LoginError> {
    Err(LoginError::KeyNotAccepted {
        host_key: LISTED.to_owned(),
    })
}

fn steps(actor: &Actor) -> Vec<PairingStep> {
    actor
        .sink
        .take()
        .into_iter()
        .filter_map(|event| match event {
            MobileEvent::Pairing { step, .. } => Some(step),
            _ => None,
        })
        .collect()
}

/// The redeem that runs since the last call, with the request that it got.
async fn redeem(actor: &Actor) -> (ChannelPeer, Value) {
    settle().await;
    let mut opened = actor.transport.take_opened();
    assert_eq!(opened.len(), 1, "one redeem runs");
    let mut opened = opened.remove(0);
    assert_eq!(opened.command, REDEEM);
    let Some(ChannelInput::Data(sent)) = opened.peer.try_input() else {
        panic!("no request");
    };
    assert_eq!(opened.peer.try_input(), Some(ChannelInput::Eof));
    (opened.peer, serde_json::from_slice(&sent).unwrap())
}

async fn say(peer: &ChannelPeer, reply: &Value) {
    assert!(peer.data(format!("{reply}\n").into_bytes()).await);
    settle().await;
}

async fn exit(peer: ChannelPeer, code: u32) {
    peer.end(ChannelEnd::Exit {
        code: Some(code),
        signal: None,
    })
    .await;
    settle().await;
}

fn paired_machine() -> Machine {
    Machine {
        id: "m1".to_owned(),
        label: "box".to_owned(),
        host: "box.tailnet.example".to_owned(),
        port: 2222,
        user: "nick".to_owned(),
        key_id: "key".to_owned(),
        connect_timeout_secs: None,
    }
}

fn paired() -> PairingOutcome {
    PairingOutcome::Paired {
        machine: paired_machine(),
    }
}

#[test]
fn an_invite_installs_the_key_and_the_machine_is_pinned_and_returned() {
    local(async {
        let actor = actor();
        actor.transport.answer_logins([verified(), verified()]);

        let answer = pair(&actor, request(&code(false)));
        let (peer, sent) = redeem(&actor).await;
        assert!(
            actor.transport.pins().is_empty(),
            "nothing is pinned before the own login"
        );
        let key = sent["key"].as_str().unwrap();
        assert!(key.starts_with("ssh-ed25519 ") && key.split(' ').count() == 2, "{key}");
        assert_eq!(sent["name"], json!("Nick's phone"));
        say(&peer, &json!({"added": true})).await;
        exit(peer, 0).await;

        assert_eq!(answer.await.unwrap(), Ok(paired()));
        assert_eq!(actor.transport.pins()["m1"], LISTED);
        let logins = actor.transport.logins();
        assert!(matches!(logins[0].key, LoginKey::Invite(_)));
        assert_eq!(logins[0].known, None, "the user confirms the first host key");
        assert_eq!(logins[0].listed, [LISTED]);
        assert_eq!(logins[1].key, LoginKey::Vault("key".to_owned()));
        assert_eq!(logins[1].known.as_deref(), Some(LISTED));
        assert_eq!(steps(&actor), [PairingStep::Connecting, PairingStep::Connecting]);
        assert_eq!(actor.transport.closed(), ["m1", "m1"], "a pairing leaves no connection");
    });
}

#[test]
fn a_machine_that_confirms_shows_its_digits_and_waits_for_its_user() {
    local(async {
        let actor = actor();
        actor.transport.answer_logins([verified(), verified()]);

        let answer = pair(&actor, request(&code(true)));
        let (peer, _) = redeem(&actor).await;
        assert_eq!(steps(&actor), [PairingStep::Connecting, PairingStep::WaitingForHost]);
        say(&peer, &json!({"confirm": "012345", "expires": 9})).await;
        let digits = "012345".to_owned();
        assert_eq!(steps(&actor), [PairingStep::Confirming { digits }]);
        tokio::time::sleep(Duration::from_secs(110)).await;
        say(&peer, &json!({"added": true})).await;
        exit(peer, 0).await;

        assert_eq!(answer.await.unwrap(), Ok(paired()));
    });
}

#[test]
fn a_declined_phone_is_not_paired_and_does_not_log_in() {
    local(async {
        let actor = actor();
        actor.transport.answer_logins([verified()]);

        let answer = pair(&actor, request(&code(true)));
        let (peer, _) = redeem(&actor).await;
        say(&peer, &json!({"confirm": "012345"})).await;
        say(&peer, &json!({"added": false, "confirmed": false})).await;
        exit(peer, 1).await;

        assert_eq!(answer.await.unwrap(), Ok(PairingOutcome::NotConfirmed));
        assert_eq!(actor.transport.logins().len(), 1);
        assert!(actor.transport.pins().is_empty());
    });
}

#[test]
fn a_machine_that_never_answers_is_not_waited_for_past_its_window() {
    for (digits, window) in [(false, 15), (true, 150)] {
        local(async {
            let actor = actor();
            actor.transport.answer_logins([verified(), refused()]);
            let start = tokio::time::Instant::now();

            let answer = pair(&actor, request(&code(true)));
            let (peer, _) = redeem(&actor).await;
            if digits {
                say(&peer, &json!({"confirm": "012345"})).await;
            }

            assert_eq!(answer.await.unwrap(), Ok(PairingOutcome::NotConfirmed));
            assert_eq!(start.elapsed().as_secs(), window);
        });
    }
}

#[test]
fn a_lost_answer_pairs_when_the_machine_took_the_key() {
    local(async {
        let actor = actor();
        actor.transport.answer_logins([verified(), verified()]);

        let answer = pair(&actor, request(&code(true)));
        let (peer, _) = redeem(&actor).await;
        say(&peer, &json!({"confirm": "012345"})).await;
        peer.end(ChannelEnd::Lost("gone".to_owned())).await;

        assert_eq!(answer.await.unwrap(), Ok(paired()));
    });
}

#[test]
fn a_used_code_is_refused_unless_the_machine_already_has_the_key() {
    local(async {
        let actor = actor();
        actor.transport.answer_logins([refused(), refused()]);
        let outcome = pair(&actor, request(&code(false))).await.unwrap();
        assert_eq!(outcome, Ok(PairingOutcome::CodeRefused));
        assert!(actor.transport.pins().is_empty());

        actor.transport.answer_logins([refused(), verified()]);
        let outcome = pair(&actor, request(&code(false))).await.unwrap();
        assert_eq!(outcome, Ok(paired()));
        let known: Vec<_> = actor.transport.logins().into_iter().map(|login| login.known).collect();
        let key = Some(LISTED.to_owned());
        assert_eq!(
            known,
            [None, key.clone(), key.clone(), key],
            "one host key from the first login on"
        );
    });
}

#[test]
fn a_redeem_that_the_machine_refuses_is_a_refused_code_and_an_unused_key_is_a_refused_key() {
    for (status, outcome) in [(1, PairingOutcome::CodeRefused), (0, PairingOutcome::KeyRefused)] {
        local(async {
            let actor = actor();
            actor.transport.answer_logins([verified(), refused()]);
            let answer = pair(&actor, request(&code(false)));
            let (peer, _) = redeem(&actor).await;
            exit(peer, status).await;
            assert_eq!(answer.await.unwrap(), Ok(outcome.clone()));
        });
    }
}

#[test]
fn a_host_key_outside_the_code_stops_the_pairing() {
    local(async {
        let actor = actor();
        let offered = "SHA256:other".to_owned();
        for (error, outcome) in [
            (
                LoginError::HostKeyNotInCode {
                    offered: offered.clone(),
                },
                PairingOutcome::HostKeyNotInCode {
                    offered: offered.clone(),
                },
            ),
            (
                LoginError::HostKeyChanged {
                    offered: offered.clone(),
                },
                PairingOutcome::HostKeyChanged { offered },
            ),
            (LoginError::HostKeyNotTrusted, PairingOutcome::HostKeyNotTrusted),
        ] {
            let before = actor.transport.logins().len();
            actor.transport.answer_logins([Err(error)]);
            assert_eq!(pair(&actor, request(&code(false))).await.unwrap(), Ok(outcome));
            assert_eq!(actor.transport.logins().len(), before + 1, "no second login");
        }
        assert!(actor.transport.take_opened().is_empty(), "nothing ran there");
        assert!(actor.transport.pins().is_empty());
    });
}

#[test]
fn a_retry_keeps_the_first_verified_host_key_and_another_code_does_not() {
    local(async {
        let actor = actor();
        let changed = || {
            Err(LoginError::HostKeyChanged {
                offered: "SHA256:other".to_owned(),
            })
        };
        actor.transport.answer_logins([refused(), refused(), changed()]);
        let _ = pair(&actor, request(&code(false))).await;
        let outcome = pair(&actor, request(&code(false))).await.unwrap();
        assert!(
            matches!(outcome, Ok(PairingOutcome::HostKeyChanged { .. })),
            "{outcome:?}"
        );
        assert_eq!(actor.transport.logins()[2].known.as_deref(), Some(LISTED));

        actor.transport.answer_logins([changed()]);
        let _ = pair(&actor, request(&code(true))).await;
        assert_eq!(actor.transport.logins()[3].known, None);
    });
}

#[test]
fn a_machine_that_accepts_after_the_cancel_is_not_pinned() {
    local(async {
        let actor = actor();
        actor.transport.answer_logins([verified(), verified()]);
        let answer = pair(&actor, request(&code(true)));
        let (peer, _) = redeem(&actor).await;

        actor.post(Command::CancelPairing {
            machine_id: "m1".to_owned(),
        });
        assert_eq!(answer.await.unwrap(), Err(MobileError::Cancelled));
        let _ = peer.data(b"{\"added\":true}\n".to_vec()).await;
        exit(peer, 0).await;

        assert_eq!(actor.transport.logins().len(), 1);
        assert!(actor.transport.pins().is_empty());
        assert_eq!(actor.transport.closed(), ["m1"], "the cancel ends the login");
    });
}

#[test]
fn a_suspended_pairing_starts_again_on_the_resume() {
    local(async {
        let actor = actor();
        actor.transport.answer_logins([verified(), refused(), verified()]);
        let answer = pair(&actor, request(&code(true)));
        let (_peer, _) = redeem(&actor).await;

        actor.post(Command::Suspend);
        settle().await;
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(actor.transport.logins().len(), 1);
        actor.post(Command::Resume);

        assert_eq!(answer.await.unwrap(), Ok(paired()));
    });
}

#[test]
fn a_machine_with_no_route_is_tried_for_a_short_time() {
    local(async {
        let actor = actor();
        let no_route = || Err(LoginError::NoRoute("no route".to_owned()));
        actor
            .transport
            .answer_logins([no_route(), no_route(), refused(), verified()]);
        assert_eq!(pair(&actor, request(&code(false))).await.unwrap(), Ok(paired()));
        assert!(steps(&actor).contains(&PairingStep::WaitingForNetwork));

        actor.transport.answer_logins([no_route(), verified(), verified()]);
        let answer = pair(&actor, request(&code(false)));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let (peer, _) = redeem(&actor).await;
        assert_eq!(
            steps(&actor),
            [
                PairingStep::Connecting,
                PairingStep::WaitingForNetwork,
                PairingStep::Connecting
            ],
            "the redeem runs on a machine that the phone reached"
        );
        exit(peer, 0).await;
        assert_eq!(answer.await.unwrap(), Ok(paired()));

        actor.transport.answer_logins((0..60).map(|_| no_route()));
        let start = tokio::time::Instant::now();
        let outcome = pair(&actor, request(&code(true))).await.unwrap();
        let reason = "no route".to_owned();
        assert_eq!(outcome, Ok(PairingOutcome::Unreachable { reason }));
        assert!(start.elapsed() <= Duration::from_secs(30), "{:?}", start.elapsed());
    });
}

#[test]
fn a_pairing_that_cannot_start_logs_in_nowhere() {
    local(async {
        let actor = actor();
        let good = request(&code(false));
        let mut no_invite = code(false);
        no_invite.invite_seed = None;
        actor
            .transport
            .hold_key("rsa", "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQC7 phone");
        for (request, class) in [
            (
                PairingRequest {
                    code: "https://example.com".to_owned(),
                    ..good.clone()
                },
                "not-a-code",
            ),
            (request(&no_invite), "code-refused"),
            (
                PairingRequest {
                    machines: vec![paired_machine()],
                    ..good.clone()
                },
                "duplicate",
            ),
            (
                PairingRequest {
                    key_id: "gone".to_owned(),
                    ..good.clone()
                },
                "failed",
            ),
            (
                PairingRequest {
                    key_id: "rsa".to_owned(),
                    ..good
                },
                "failed",
            ),
        ] {
            let outcome = pair(&actor, request).await.unwrap().unwrap();
            assert_eq!(outcome.class(), class);
        }
        assert!(actor.transport.logins().is_empty());
    });
}

#[test]
fn a_pairing_logs_its_steps_and_never_the_code_the_digits_or_a_fingerprint() {
    let captured = Captured::new();
    captured.run(|| {
        local(async {
            let actor = actor();
            actor.transport.answer_logins([verified(), verified()]);
            let answer = pair(&actor, request(&code(true)));
            let (peer, _) = redeem(&actor).await;
            say(&peer, &json!({"confirm": "918273"})).await;
            exit(peer, 0).await;
            answer.await.unwrap().unwrap();
        });
    });
    let text = captured.text();
    assert!(text.contains("pairing ended machine=m1 outcome=paired"), "{text}");
    for secret in ["918273", "SHA256:", "ngterm://", "ssh-ed25519 "] {
        assert!(!text.contains(secret), "{secret} in:\n{text}");
    }
}
