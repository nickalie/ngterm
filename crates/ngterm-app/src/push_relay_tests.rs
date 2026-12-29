use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::sync::mpsc;

use ngterm_core::held_questions::HeldQuestions;
use ngterm_core::model::WindowLibrary;
use ngterm_core::paths::MapEnv;
use ngterm_core::phones::PhoneKey;
use ngterm_core::{CoreConfig, CoreState};
use ngterm_proto::command::SessionCmd;
use ngterm_proto::{AppIdentity, Args, Command, Request as ControlRequest};
use uuid::Uuid;

use super::*;

fn alert() -> Alert {
    Alert {
        registration: "reg_1".to_owned(),
        host_name: "studio".to_owned(),
        session_name: "build".to_owned(),
        window: Uuid::from_u128(1),
        session: Uuid::from_u128(2),
        pane: Uuid::from_u128(3),
        question: None,
        expires_in: 600,
    }
}

/// A request as the relay got it: its first line, its headers in lowercase, and its body.
struct Request {
    line: String,
    headers: Vec<String>,
    body: serde_json::Value,
}

/// A relay on loopback that answers one request with `status`, which can bring headers, and `body`; its address, and
/// the request.
fn relay(status: &str, body: &str) -> (String, mpsc::Receiver<Request>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (sender, requests) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line.trim_end().is_empty() {
                break;
            }
            head.push(line.trim_end().to_owned());
        }
        let line = head.remove(0);
        let headers: Vec<String> = head.iter().map(|header| header.to_ascii_lowercase()).collect();
        let length = headers
            .iter()
            .find_map(|header| header.strip_prefix("content-length: "))
            .map_or(0, |length| length.parse().unwrap());
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body = serde_json::from_slice(&body).unwrap_or_default();
        let _ = sender.send(Request { line, headers, body });
        stream.write_all(answer.as_bytes()).unwrap();
    });
    (address, requests)
}

#[test]
fn an_alert_is_posted_as_json_to_the_push_route() {
    let (address, requests) = relay("200 OK", r#"{"sent":true}"#);
    assert_eq!(Relay::new(&address).send(&alert()), Answer::Sent);
    let request = requests.recv().unwrap();
    assert_eq!(request.line, "POST /push HTTP/1.1");
    let json = "content-type: application/json".to_owned();
    assert!(request.headers.contains(&json), "{:?}", request.headers);
    assert_eq!(request.body, serde_json::to_value(alert()).unwrap());
}

#[test]
fn only_the_words_of_the_relay_end_a_registration() {
    let cases = [
        ("200 OK", "", Answer::Sent),
        ("410 Gone", r#"{"error":"unregistered"}"#, Answer::Unregistered),
        ("403 Forbidden", r#"{"error":"bad registration"}"#, Answer::Unregistered),
        ("403 Forbidden", "<html>blocked</html>", Answer::Failed),
        ("403 Forbidden", r#"{"error":"attestation refused"}"#, Answer::Failed),
        ("429 Too Many Requests", r#"{"error":"rate limited"}"#, Answer::Failed),
        ("502 Bad Gateway", "", Answer::Failed),
    ];
    for (status, body, expected) in cases {
        let (address, _requests) = relay(status, body);
        assert_eq!(Relay::new(&address).send(&alert()), expected, "{status} {body}");
    }
}

#[test]
fn an_alert_follows_the_relay_to_no_other_host() {
    let (other, elsewhere) = relay("200 OK", "");
    let (address, _requests) = relay(&format!("302 Found\r\nLocation: {other}/push"), "");
    assert_eq!(Relay::new(&address).send(&alert()), Answer::Failed);
    assert!(elsewhere.try_recv().is_err());
}

#[test]
fn a_relay_that_does_not_answer_fails_the_alert() {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    assert_eq!(Relay::new(&format!("http://{closed}")).send(&alert()), Answer::Failed);
}

/// A host that nobody uses, with a paired phone and the alerts of `start`, and its session, which is blocked now.
fn blocked_host(start: impl FnOnce(&mut Core)) -> (Core, Uuid) {
    let library = WindowLibrary::seeded("/");
    let window = library.active_window_id().unwrap();
    let session = library.store(window).unwrap().sessions().next().unwrap().id();
    let config = CoreConfig {
        app: AppIdentity::from_recorded("0.1.0", None),
        capabilities: Vec::new(),
    };
    let state = CoreState {
        library,
        ..CoreState::default()
    };
    let mut core = Core::new(config, state);
    core.set_presenter_only();
    core.hold_questions(HeldQuestions::default(), Box::new(|| true));
    start(&mut core);
    let blocked = core.dispatch(&ControlRequest {
        cmd: Command::Session(SessionCmd::Status),
        target: Some(session.to_string()),
        args: Some(Args {
            status: Some("blocked".to_owned()),
            ..Args::default()
        }),
    });
    assert!(blocked.ok, "{blocked:?}");
    let _ = core.commit();
    (core, session)
}

#[test]
fn a_blocked_session_reaches_the_relay_with_the_registration_of_the_paired_phone() {
    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El";
    let home = tempfile::tempdir().unwrap();
    let env = MapEnv::new()
        .with_passwd_home(home.path())
        .with("NGTERM_SSH_FIXTURE", home.path())
        .with("NGTERM_STATE_DIR", home.path().join("state"));
    let keys = HostIdentity::current(&env).keys_file().to_owned();
    std::fs::create_dir_all(keys.parent().unwrap()).unwrap();
    let line = format!("restrict,pty {KEY} ngterm-phone:0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f:2026-12-01:Pocket\n");
    std::fs::write(&keys, line).unwrap();
    PushBook::new(&paths::state_dir(&env))
        .set("reg_1", &PhoneKey::parse(KEY).unwrap(), &AuthorizedPhones::new(keys))
        .unwrap();
    let (address, requests) = relay("200 OK", r#"{"sent":true}"#);

    let (mut core, session) = blocked_host(|core| core.alert_phones(alerts(&address, &env, "studio")));
    let (sender, outcomes) = mpsc::channel();
    deliver(core.take_phone_alerts(), move |outcome| sender.send(outcome).unwrap());
    core.record_phone_alert(outcomes.recv_timeout(Duration::from_secs(20)).unwrap());

    let sent = requests.recv_timeout(Duration::from_secs(20)).unwrap().body;
    assert_eq!(
        (&sent["registration"], &sent["hostName"]),
        (&"reg_1".into(), &"studio".into())
    );
    let id = serde_json::to_value(session).unwrap();
    assert_eq!((&sent["session"], &sent["expiresIn"]), (&id, &600.into()));
}

/// No build of today has an address, so an alert that is due goes nowhere.
#[test]
fn a_host_alerts_only_with_a_relay_address() {
    let home = tempfile::tempdir().unwrap();
    let env = MapEnv::new().with_passwd_home(home.path());
    let (mut core, _) = blocked_host(|core| install(core, &env, "studio"));
    assert_eq!(!core.take_phone_alerts().is_empty(), relay_address().is_some());
}
