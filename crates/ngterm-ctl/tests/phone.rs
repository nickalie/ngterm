//! The built `ngtermctl phone` on a directory that `NGTERM_SSH_FIXTURE` puts in place of the user's home and of sshd's
//! own. A login through a real sshd is `conformance/tests/cli/test_phone_cli.py`'s.

use std::io::{BufRead as _, BufReader, Error, Write as _};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use ngterm_core::phones::invite::{LIFETIME, Seed};
use ngterm_core::phones::{AuthorizedPhones, PairingInvite, now, parse_id};
use serde_json::{Value, json};

const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El";
const INVITE_KEY: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIDqzJaizPyIEuWSayJWZD6LFeesKbQXDdLlMfySgsrZC";
const ID: &str = "0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f";

type TestResult<T = ()> = std::io::Result<T>;

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> TestResult<Self> {
        tempfile::tempdir().map(Self)
    }

    fn keys(&self) -> PathBuf {
        self.0.path().join(".ssh").join("authorized_keys")
    }

    /// A keys file with one phone, whose line has an older version's options.
    fn paired() -> TestResult<Self> {
        let fixture = Self::new()?;
        std::fs::create_dir(fixture.0.path().join(".ssh"))?;
        let line = format!("restrict,pty {KEY} ngterm-phone:{ID}:2026-12-01:Pocket\n");
        std::fs::write(fixture.keys(), line)?;
        Ok(fixture)
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ngtermctl"));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("NGTERM_") {
                command.env_remove(name);
            }
        }
        command
            .arg("phone")
            .args(arguments)
            .env("NGTERM_SSH_FIXTURE", self.0.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, arguments: &[&str]) -> TestResult<(Option<i32>, String, String)> {
        Ok(outcome(&self.command(arguments).output()?))
    }
}

fn outcome(output: &Output) -> (Option<i32>, String, String) {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (output.status.code(), text(&output.stdout), text(&output.stderr))
}

fn printed(text: &str) -> (Option<i32>, String, String) {
    (Some(0), format!("{text}\n"), String::new())
}

fn refused(text: &str) -> (Option<i32>, String, String) {
    (Some(1), String::new(), format!("Error: {text}\n"))
}

#[test]
fn a_paired_phone_is_listed_upgraded_and_removed() -> TestResult {
    let fixture = Fixture::paired()?;
    let row = format!("Pocket  paired 2026-12-01  {ID}");
    assert_eq!(fixture.run(&["list"])?, printed(&row));
    assert_eq!(fixture.run(&["upgrade", "--key", KEY])?, printed("changed"));
    assert_eq!(fixture.run(&["upgrade", "--key", KEY])?, printed("current"));
    assert_eq!(fixture.run(&["remove", "Pocket"])?, printed("removed Pocket"));
    assert_eq!(fixture.run(&["remove", "Pocket"])?, refused("no phone Pocket"));
    assert_eq!(fixture.run(&["list"])?, printed("no phones"));
    Ok(())
}

#[test]
fn a_request_with_no_invite_is_refused() -> TestResult {
    let fixture = Fixture::new()?;
    let mut child = fixture.command(&["redeem", ID]).stdin(Stdio::piped()).spawn()?;
    let request = format!(r#"{{"key":"{KEY}","name":"Pocket"}}"#);
    if let Some(mut input) = child.stdin.take() {
        input.write_all(request.as_bytes())?;
    }
    let refusal = refused("this pairing code was already used or cancelled; show a new one");
    assert_eq!(outcome(&child.wait_with_output()?), refusal);
    assert!(!fixture.keys().exists());
    Ok(())
}

#[test]
fn a_request_waits_for_the_host_and_then_prints_the_phone() -> TestResult {
    let fixture = Fixture::new()?;
    let phones = AuthorizedPhones::new(fixture.keys());
    let id = parse_id(ID).unwrap();
    let invite = PairingInvite {
        id,
        seed: Seed::new([0; 32]),
        public_key: INVITE_KEY.to_owned(),
        expires: now() + LIFETIME,
    };
    phones
        .add_invite(&invite, "/opt/ngterm/ngtermctl", true, now())
        .map_err(Error::other)?;

    let mut child = fixture.command(&["redeem", ID]).stdin(Stdio::piped()).spawn()?;
    let request = json!({"key": KEY, "name": "Pocket"}).to_string();
    child.stdin.take().unwrap().write_all(request.as_bytes())?;
    let mut replies = BufReader::new(child.stdout.take().unwrap()).lines();
    let asked: Value = serde_json::from_str(&replies.next().unwrap()?)?;
    assert_eq!(asked["confirm"].as_str().map(str::len), Some(6), "{asked}");

    std::thread::sleep(Duration::from_millis(200));
    assert!(child.try_wait()?.is_none(), "ended before the host answered");
    phones.confirm(id, now).map_err(Error::other)?;
    let added: Value = serde_json::from_str(&replies.next().unwrap()?)?;
    let paired = &phones.list().map_err(Error::other)?[0].paired;
    assert_eq!(
        added,
        json!({"added": true, "phone": {"id": ID, "name": "Pocket", "paired": paired}})
    );
    assert!(replies.next().is_none());
    assert!(child.wait()?.success());
    Ok(())
}

#[test]
fn pair_refuses_an_input_that_is_no_terminal() -> TestResult {
    let refusal = refused("phone pair asks you to confirm the phone, so it needs a terminal");
    assert_eq!(Fixture::new()?.run(&["pair"])?, refusal);
    Ok(())
}

/// The sshd that the fixture's config names does not run, or this machine has none.
#[cfg(unix)]
#[test]
fn pair_on_a_terminal_shows_no_code_without_an_ssh_server() -> TestResult {
    use std::os::fd::{FromRawFd as _, OwnedFd};

    let fixture = Fixture::new()?;
    let config = "Port 1\nListenAddress 127.0.0.1\n";
    std::fs::write(fixture.0.path().join("sshd_config"), config)?;
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: both descriptors are writable locals, and the optional name, modes and size are null.
    let opened = unsafe {
        libc::openpty(
            &raw mut master,
            &raw mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0);
    // SAFETY: `openpty` gave this descriptor to this process alone.
    let _master = unsafe { OwnedFd::from_raw_fd(master) };
    // SAFETY: as above.
    let slave = unsafe { OwnedFd::from_raw_fd(slave) };

    let output = fixture
        .command(&["pair", "--address", "127.0.0.1"])
        .stdin(slave)
        .output()?;
    let (code, stdout, stderr) = outcome(&output);
    assert_eq!((code, stdout.as_str()), (Some(1), ""), "{stderr}");
    assert!(stderr.starts_with("Error: no pairing code: "), "{stderr}");
    assert!(!fixture.keys().exists());
    Ok(())
}
