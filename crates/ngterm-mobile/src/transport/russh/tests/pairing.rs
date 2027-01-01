//! The logins of a pairing against the in-process ssh server.

use ngterm_core::phones::invite::Seed;

use super::*;
use crate::transport::{LoggedIn, Login, LoginError, LoginKey};

const SEED: [u8; 32] = [7; 32];
const OTHER: &str = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn login(server: &TestServer, key: LoginKey) -> Login {
    Login {
        machine_id: "m1".to_owned(),
        host: "127.0.0.1".to_owned(),
        port: server.port,
        user: USER.to_owned(),
        key,
        listed: vec![server.fingerprint()],
        known: None,
    }
}

fn invite() -> LoginKey {
    LoginKey::Invite(Seed::new(SEED))
}

/// A server that accepts the invite's key and logs each authentication.
async fn inviting() -> TestServer {
    let script = Script {
        logs_auth: true,
        ..Script::default()
    };
    TestServer::start_with(keys::from_seed(&SEED).public_key(), script).await
}

/// Logs in while the user answers the host key question with `trust`; the question's fingerprint too.
async fn answered(
    fixture: &mut Fixture,
    login: &Login,
    trust: bool,
) -> (Result<LoggedIn<RusshConnection>, LoginError>, String) {
    let Fixture { transport, events, .. } = fixture;
    zip(transport.log_in(login), async {
        let Some(MobileEvent::HostKeyUnknown { fingerprint, .. }) = events.recv().await else {
            panic!("no question");
        };
        transport.answer_host_key("m1", &fingerprint, trust);
        fingerprint
    })
    .await
}

fn failure(result: Result<LoggedIn<RusshConnection>, LoginError>) -> LoginError {
    result.err().expect("the login fails")
}

#[test]
fn a_listed_host_key_waits_for_the_user_and_the_login_pins_nothing() {
    run(async {
        let mut fixture = fixture(quick());
        let server = inviting().await;

        let (reached, asked) = answered(&mut fixture, &login(&server, invite()), true).await;

        let logged_in = reached.unwrap_or_else(|error| panic!("{error:?}"));
        assert_eq!(asked, server.fingerprint());
        assert_eq!(logged_in.host_key, server.fingerprint());
        assert_eq!(fixture.transport.pinned_host_key("m1"), None);
        let mut channel = logged_in.connection.exec("echo hi", None).await.unwrap();
        assert_eq!(drain(&mut channel).await.0, b"hi");
    });
}

#[test]
fn a_host_key_that_the_user_does_not_trust_ends_the_login_before_authentication() {
    run(async {
        let mut fixture = fixture(quick());
        let server = inviting().await;
        let (reached, _) = answered(&mut fixture, &login(&server, invite()), false).await;
        assert_eq!(failure(reached), LoginError::HostKeyNotTrusted);
        assert!(server.log().is_empty());
    });
}

#[test]
fn a_host_key_outside_the_code_gets_no_question_and_no_authentication() {
    run(async {
        let mut fixture = fixture(quick());
        let server = inviting().await;
        let offered = server.fingerprint();

        let unlisted = Login {
            listed: vec![OTHER.to_owned()],
            ..login(&server, invite())
        };
        let reached = fixture.transport.log_in(&unlisted).await;
        assert_eq!(
            failure(reached),
            LoginError::HostKeyNotInCode {
                offered: offered.clone()
            }
        );

        let changed = Login {
            known: Some(OTHER.to_owned()),
            ..login(&server, invite())
        };
        let reached = fixture.transport.log_in(&changed).await;
        assert_eq!(failure(reached), LoginError::HostKeyChanged { offered });

        assert!(server.log().is_empty(), "no authentication");
        assert!(fixture.events.try_recv().is_err(), "no question");
        assert_eq!(fixture.transport.pinned_host_key("m1"), None);
    });
}

#[test]
fn the_known_host_key_asks_nothing_and_a_refused_key_names_it() {
    run(async {
        let mut fixture = fixture(quick());
        let server = inviting().await;
        let own = Login {
            known: Some(server.fingerprint()),
            ..login(&server, LoginKey::Vault(KEY_ID.to_owned()))
        };

        let reached = fixture.transport.log_in(&own).await;

        let host_key = server.fingerprint();
        assert_eq!(failure(reached), LoginError::KeyNotAccepted { host_key });
        assert_eq!(server.log(), ["auth"]);
        assert!(fixture.events.try_recv().is_err(), "no question");
    });
}

#[test]
fn a_login_without_its_key_or_its_machine_says_which() {
    run(async {
        let fixture = fixture(quick());
        let server = inviting().await;
        let no_key = login(&server, LoginKey::Vault("gone".to_owned()));
        let reached = fixture.transport.log_in(&no_key).await;
        assert!(matches!(failure(reached), LoginError::NoKey(_)));
        assert!(fixture.transport.authorized_key("gone").is_err());

        let port = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let nobody = Login {
            port,
            ..login(&server, invite())
        };
        let reached = fixture.transport.log_in(&nobody).await;
        assert!(matches!(failure(reached), LoginError::Unreachable(_)));
    });
}

#[test]
fn the_apps_key_is_given_as_an_authorized_line_and_a_pairing_pins_what_it_verified() {
    let fixture = fixture(quick());
    let line = fixture.transport.authorized_key(KEY_ID).unwrap();
    assert_eq!(
        PublicKey::from_openssh(&line).unwrap().key_data(),
        fixture.public.key_data()
    );
    fixture.transport.pin_host_key("m1", OTHER);
    assert_eq!(fixture.transport.pinned_host_key("m1").as_deref(), Some(OTHER));
}
