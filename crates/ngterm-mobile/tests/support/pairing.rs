//! A new phone and the machine that it pairs with ([`a_phone_pairs_with_a_code`]): the machine makes the code as
//! `ngtermctl phone pair` does, for an `sshd` with no forced command, whose key lines run the real `ngtermctl phone
//! redeem`. All of them use the private home's keys file. The paired phone then connects through the world's own `sshd`,
//! which gets the line that the pairing wrote.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use ngterm_core::phones::{
    self, Addition, AuthorizedPhones, HostIdentity, Invitation, InviteState, PairingInvite, Redemption,
};
use ngterm_mobile::api::generate_key;
use ngterm_mobile::catalog::CatalogState;
use ngterm_mobile::pairing::{PairingOutcome, PairingRequest, PairingStep};
use ngterm_mobile::questions::QuestionOutcome;
use ngterm_mobile::{AskReply, HostKeyStore, KeyPair, MobileEvent, RemoteSession, session_waits};
use serde_json::Value;

use crate::machine::{World, account};
use crate::notices::{made_on_the_machine, show};
use crate::phone::{Client, KEY_ID, MACHINE_ID, Vault, block_on, poll};
use crate::picks::ask_result;
use crate::sshd::Sshd;

const DEVICE: &str = "e2e-phone";

#[derive(Default)]
struct Pins(Mutex<HashMap<String, String>>);

impl HostKeyStore for Pins {
    fn pinned(&self, machine_id: String) -> Option<String> {
        let pins = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pins.get(&machine_id).cloned()
    }

    fn pin(&self, machine_id: String, fingerprint: String) {
        let mut pins = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pins.insert(machine_id, fingerprint);
    }
}

/// The machine's side of a pairing.
struct Host {
    identity: HostIdentity,
    store: AuthorizedPhones,
    redeemer: String,
    sshd: Sshd,
}

impl Host {
    fn start(world: &World, binary: &Path) -> Self {
        let home = world.headless.private.home.clone();
        let keys = home.join(".ssh/authorized_keys");
        let directory = world.work.join("pair");
        fs::create_dir_all(&directory).expect("create the pairing sshd's directory");
        // the machine reads its public host keys from beside the private ones
        let host_key = world.work.join("sshd/host_ed25519");
        let public = Command::new("ssh-keygen").arg("-y").arg("-f").arg(&host_key).output();
        let public = public.expect("run ssh-keygen").stdout;
        fs::write(host_key.with_extension("pub"), public).expect("write the public host key");
        let sshd = Sshd::start_for_phones(
            binary,
            &directory,
            &account(),
            &host_key,
            &keys,
            &[("HOME", &home), ("NGTERM_SSH_FIXTURE", &home)],
        )
        .unwrap_or_else(|error| panic!("start the pairing sshd: {error}"));
        let config = directory.join("sshd_config");
        let identity = HostIdentity::new(&account(), &home, &directory)
            .serving(binary.to_str(), Some(config.to_str().expect("a UTF-8 path")));
        let program = world.headless.private.stage.join("bin/ngtermctl");
        Self {
            identity,
            store: AuthorizedPhones::new(keys),
            redeemer: phones::redeemer_at(&program).expect("the staged ngtermctl"),
            sshd,
        }
    }

    /// A code that needs the user's word on the machine.
    fn invite(&self) -> (String, PairingInvite) {
        let redemption = Redemption {
            redeemer: &self.redeemer,
            confirm: true,
        };
        let port = Some(self.sshd.port());
        match self
            .identity
            .invite("127.0.0.1", port, &self.store, redemption, phones::now())
        {
            Invitation::Issued(code, invite) => (code.url(), invite),
            Invitation::Refused(reason) => panic!("no pairing code: {reason}"),
        }
    }
}

fn request(code: &str) -> PairingRequest {
    PairingRequest {
        machine_id: MACHINE_ID.to_owned(),
        code: code.to_owned(),
        key_id: KEY_ID.to_owned(),
        device_name: DEVICE.to_owned(),
        machines: Vec::new(),
    }
}

/// A phone with a key of its own that no machine knows, and no host key pinned.
fn new_phone(label: &'static str) -> (Client, KeyPair, Arc<Pins>) {
    let key = generate_key(DEVICE.to_owned()).expect("the phone's key");
    let pins = Arc::new(Pins::default());
    let client = Client::with_stores(
        label,
        Vault::holding(&key.private_key),
        Arc::clone(&pins) as Arc<dyn HostKeyStore>,
    );
    (client, key, pins)
}

/// Starts the pairing of `phone` with `code`, and trusts the host key once the phone asks; the end of the pairing.
fn pair(phone: &Client, world: &World, code: &str) -> thread::JoinHandle<PairingOutcome> {
    let (mobile, request) = (Arc::clone(&phone.core), request(code));
    let pairing = thread::spawn(move || block_on(mobile.pair(request)).expect("the pairing's end"));
    let offered = next(phone, "the host key's question", |event| match event {
        MobileEvent::HostKeyUnknown { fingerprint, .. } => Some(fingerprint),
        _ => None,
    });
    assert_eq!(offered, world.host_fingerprint);
    phone
        .core
        .answer_host_key(MACHINE_ID.to_owned(), offered, true)
        .expect("trust the host key");
    pairing
}

fn next<T>(phone: &Client, what: &str, matches: impl Fn(MobileEvent) -> Option<T>) -> T {
    poll(what, || phone.events.try_iter().find_map(&matches))
}

/// The phone and the machine show the same digits, and the phone is added once the machine's user says so. Another phone
/// with the same code is refused.
pub(crate) fn a_phone_pairs_with_a_code(world: &World, binary: &Path) -> Client {
    let host = Host::start(world, binary);
    let (code, invite) = host.invite();
    let (phone, key, pins) = new_phone("paired phone");
    let pairing = pair(&phone, world, &code);
    let shown = next(&phone, "the digits", |event| match event {
        MobileEvent::Pairing {
            step: PairingStep::Confirming { digits },
            ..
        } => Some(digits),
        _ => None,
    });
    let state = host.store.invite_state(invite.id).expect("the request");
    let InviteState::Confirming(pending) = state else {
        panic!("no request on the machine: {state:?}")
    };
    assert_eq!((pending.digits, pending.name.as_str()), (shown, DEVICE));
    let added = host.store.confirm(invite.id, phones::now).expect("add the phone");
    assert!(matches!(added, Addition::Added(_)), "{added:?}");

    let outcome = pairing.join().expect("the pairing");
    let PairingOutcome::Paired { machine } = outcome else {
        panic!("not paired: {outcome:?}\n{}", host.sshd.log_text())
    };
    assert_eq!((machine.port, machine.user), (host.sshd.port(), account()));
    assert_eq!(pins.pinned(MACHINE_ID.to_owned()), Some(world.host_fingerprint.clone()));

    let (other, _, none) = new_phone("late phone");
    let refused = pair(&other, world, &code).join().expect("the second pairing");
    assert_eq!(refused, PairingOutcome::CodeRefused);
    assert_eq!(none.pinned(MACHINE_ID.to_owned()), None);

    let line = fs::read_to_string(host.store.file()).expect("the keys file");
    let public = key.authorized_key.split(' ').nth(1).expect("the key's body");
    assert!(line.contains(public) && line.starts_with("restrict,pty"), "{line}");
    let world_keys = world.work.join("sshd/authorized_keys");
    let mut keys = OpenOptions::new()
        .append(true)
        .open(world_keys)
        .expect("the world's keys file");
    keys.write_all(line.as_bytes()).expect("add the phone's line");
    phone.connect(world.proxy.port());
    assert_eq!(phone.list(), world.headless.tree());
    phone
}

fn row<'a>(rows: &'a [RemoteSession], id: &str) -> Option<&'a RemoteSession> {
    rows.iter().find(|row| row.id.eq_ignore_ascii_case(id))
}

/// A status set on the machine reaches the row with its time.
pub(crate) fn the_list_shows_what_the_agents_do(world: &World, phone: &mut Client) {
    phone.wait("the catalog connected", |seen| {
        seen.catalog.last() == Some(&CatalogState::Connected)
    });
    let session = made_on_the_machine(world, "e2e-status");
    let before = phones::now() * 1000;
    let status = ["session", "status", "blocked", "--target", &session, "--pane", "left"];
    world.headless.ctl(&status).expect("set the status");
    let blocked =
        |rows: &[RemoteSession]| row(rows, &session).is_some_and(|row| row.status.as_deref() == Some("blocked"));
    let rows = phone.wait_rows("the blocked session", blocked);
    let row = row(&rows, &session).expect("the row");
    let since = row.status_since_ms.expect("the status's time");
    assert!((before..=phones::now() * 1000 + 1000).contains(&since), "{since}");
    assert!(session_waits(row.clone()));
}

/// Asks as the agent of `session`'s pane; the ask's id, or why the machine left it to the terminal.
fn hold(world: &World, session: &str) -> Result<String, String> {
    let ask = [
        "ask",
        "Run the tests?",
        "--no-block",
        "--button",
        "yes=Yes",
        "--button",
        "no=No",
        "--agent-question",
        "--target",
        session,
        "--pane",
        "left",
    ];
    let output = world.headless.ctl(&ask)?;
    let opened: Value = serde_json::from_str(output.trim()).map_err(|_| output.clone())?;
    opened["id"].as_str().map(str::to_owned).ok_or(output)
}

fn yes() -> AskReply {
    AskReply {
        button: Some("yes".to_owned()),
        text: None,
        selected: None,
    }
}

pub(crate) fn a_held_question_takes_one_answer(world: &World, phone: &mut Client) {
    let session = made_on_the_machine(world, "e2e-question");
    let id = poll("the machine holds the question", || hold(world, &session).ok());
    let holds = |rows: &[RemoteSession]| {
        let question = row(rows, &session).and_then(|row| row.question.as_ref());
        question.is_some_and(|held| held.ask.id == id)
    };
    let rows = phone.wait_rows("the question", holds);
    let held = row(&rows, &session)
        .and_then(|row| row.question.clone())
        .expect("the question");
    assert_eq!(held.ask.title, "Run the tests?");
    let answer = || {
        let core = &phone.core;
        block_on(core.answer_question(MACHINE_ID.to_owned(), held.pane_id.clone(), id.clone(), yes()))
    };
    assert_eq!(answer(), Ok(QuestionOutcome::Accepted));
    assert_eq!(ask_result(world, &id)["id"], "yes");
    phone.wait_rows("the question gone", |rows| {
        row(rows, &session).is_some_and(|row| row.question.is_none())
    });
    let answer = phone
        .core
        .answer_question(MACHINE_ID.to_owned(), held.pane_id, id, yes());
    assert_eq!(block_on(answer), Ok(QuestionOutcome::Ended));
}

pub(crate) fn a_shown_pane_keeps_its_questions_in_the_terminal(world: &World, phone: &mut Client) {
    let session = made_on_the_machine(world, "e2e-presence");
    phone.wait_rows("the session", |rows| row(rows, &session).is_some());
    let pane = show(phone, &session);
    phone.wait("the machine's word", |seen| seen.presence.last() == Some(&true));
    let refused = hold(world, &session).expect_err("the phone shows the pane");
    assert!(refused.contains("not presented"), "{refused}");
    phone
        .core
        .hide_pane(MACHINE_ID.to_owned(), session.clone(), pane)
        .expect("hide the pane");
    phone
        .core
        .detach_session(MACHINE_ID.to_owned(), session.clone())
        .expect("detach the session");
    poll("a question held again", || {
        thread::sleep(Duration::from_millis(200));
        hold(world, &session).ok()
    });
}
