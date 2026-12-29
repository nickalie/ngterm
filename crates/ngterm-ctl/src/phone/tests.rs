use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::Parser as _;
use ngterm_core::phones::authorized::CONFIRM_WINDOW;
use ngterm_core::phones::invite::{LIFETIME, Seed};
#[cfg(unix)]
use ngterm_core::phones::now;
use ngterm_core::phones::{PairingCode, PairingInvite};
use ngterm_core::remote::tree::RemoteCommandResult;
use uuid::Uuid;

use super::pair::{Context, ask, read_answer, terminal_qr};
use super::redeem::{Clock, read_request};
use super::*;
use crate::{Command, Ngtermctl};

const KEY: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBB0YWn5nI3/jcOIN+av2gXa399urzWd1fBZRbanwNs2n2UVPMidCTr3W5gIQZZTSQXcqNM7FLTukswiL2udTvGI= ngterm";
const OTHER_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIN3E0V3cyG8bXmMEn8VhBoQPkGg8LLbsCxH7mLpg8Z4h ngterm";
const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El";
const INVITE_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACA6syWosz8iBLlkmsiVmQ+ixXnrCm0Fw3S5TH8koLK2QgAAAIjIhbFIyIWx
SAAAAAtzc2gtZWQyNTUxOQAAACA6syWosz8iBLlkmsiVmQ+ixXnrCm0Fw3S5TH8koLK2Qg
AAAEAtBrigA88LXhvB+7ojwvVOZMzKXX963M/8RL75JtXWxDqzJaizPyIEuWSayJWZD6LF
eesKbQXDdLlMfySgsrZCAAAAAAECAwQF
-----END OPENSSH PRIVATE KEY-----
";
const INVITE_PUBLIC_KEY: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIDqzJaizPyIEuWSayJWZD6LFeesKbQXDdLlMfySgsrZC";
const REDEEMER: &str = "/opt/ngterm/ngtermctl";
const START: i64 = 1_800_000_000;

/// What the host's sshd says and shows.
#[derive(Clone)]
struct Sshd {
    keys_file: &'static str,
    force_command: &'static str,
    tunnel: &'static str,
    listening: bool,
    matching: bool,
}

const SSHD: Sshd = Sshd {
    keys_file: ".ssh/authorized_keys",
    force_command: "none",
    tunnel: "no",
    listening: true,
    matching: true,
};

fn printed(stdout: &str) -> Option<RemoteCommandResult> {
    RemoteCommandResult {
        status: 0,
        stdout: stdout.to_owned(),
        stderr: String::new(),
    }
    .into()
}

impl Sshd {
    fn answer(&self, argv: &[String]) -> Option<RemoteCommandResult> {
        let named = |word: &str| argv.iter().any(|argument| argument == word);
        match argv[0].as_str() {
            "ssh-keyscan" if self.listening => printed(&format!("host {HOST_KEY}\n")),
            "ssh-keyscan" => printed(""),
            "ssh-keygen" => {
                std::fs::write(argv.last()?, INVITE_KEY).ok()?;
                printed("")
            }
            "tailscale" => printed(r#"{"Self":{"DNSName":"box.ts.net."}}"#),
            _ if named("-C") && !self.matching => Some(RemoteCommandResult {
                status: 255,
                stdout: String::new(),
                stderr: "/etc/ssh/sshd_config.d/50-cloud-init.conf: Permission denied\n".to_owned(),
            }),
            program if program.ends_with("sshd") => printed(&format!(
                "port 2222\nauthorizedkeysfile {}\nforcecommand {}\npermittunnel {}\n",
                self.keys_file, self.force_command, self.tunnel
            )),
            _ => None,
        }
    }
}

struct Host {
    root: tempfile::TempDir,
    phones: AuthorizedPhones,
}

/// What the user and the phones do while a pairing waits.
struct Scene<'a> {
    arguments: &'a [&'a str],
    during_wait: &'a dyn Fn(&Cell<i64>),
    answer: &'a dyn Fn(Duration) -> Option<String>,
}

impl Host {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("etc")).unwrap();
        std::fs::write(root.path().join("etc/ssh_host_ed25519_key.pub"), HOST_KEY).unwrap();
        let phones = AuthorizedPhones::new(root.path().join("home/.ssh/authorized_keys"));
        Self { root, phones }
    }

    fn identity(&self, sshd: Sshd) -> HostIdentity {
        identity("me", self.root.path(), sshd)
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.phones.file()).unwrap_or_default()
    }

    fn names(&self) -> Vec<String> {
        self.phones
            .list()
            .unwrap()
            .into_iter()
            .map(|phone| phone.name)
            .collect()
    }

    /// The id of the invite a code now carries.
    fn invite_id(&self) -> Option<Uuid> {
        parse_id(self.text().split("ngterm-pairing:").nth(1)?.get(..36)?)
    }

    fn install(&self, confirm: bool) -> Uuid {
        let invite = PairingInvite {
            id: Uuid::new_v4(),
            seed: Seed::new([0; 32]),
            public_key: INVITE_PUBLIC_KEY.to_owned(),
            expires: START + LIFETIME,
        };
        self.phones.add_invite(&invite, REDEEMER, confirm, START).unwrap();
        invite.id
    }

    fn add(&self, key: &str, name: &str) {
        self.ask(Some(self.install(false)), key, name, START);
    }

    /// A phone that uses code `id`.
    fn ask(&self, id: Option<Uuid>, key: &str, name: &str, at: i64) {
        let key = PhoneKey::parse(key).unwrap();
        let _ = self
            .phones
            .redeem(id.unwrap(), &key, name, || at, || "482913".to_owned());
    }

    fn pair_with(
        &self,
        identity: HostIdentity,
        scene: &Scene<'_>,
        interrupted: &dyn Fn(Box<dyn Fn() + Send + Sync>) -> std::io::Result<()>,
    ) -> (Vec<String>, Result<(), String>) {
        let clock = Cell::new(START);
        let lines = RefCell::new(Vec::<String>::new());
        let context = Context {
            identity,
            phones: self.phones.clone(),
            redeemer: REDEEMER.to_owned(),
            now: &|| clock.get(),
            wait: &|| (scene.during_wait)(&clock),
            interrupted,
            ask: &|question, within| {
                let shown = lines.borrow().last().cloned().unwrap_or_default();
                assert!(
                    shown.ends_with("the phone shows 482 913."),
                    "asked before the digits: {shown}"
                );
                question();
                Ok((scene.answer)(within))
            },
        };
        let result = pair(scene.arguments).pair(&context, &mut |line| lines.borrow_mut().push(line));
        (lines.take(), result.map_err(message))
    }

    fn pair(&self, scene: &Scene<'_>) -> (Vec<String>, Result<(), String>) {
        self.pair_with(self.identity(SSHD), scene, &|_| Ok(()))
    }

    /// The reason a pairing on `sshd` gives no code.
    fn refusal(&self, sshd: Sshd) -> String {
        let scene = Scene {
            arguments: &[],
            during_wait: &|_| panic!("a code was shown"),
            answer: &|_| None,
        };
        let (lines, result) = self.pair_with(self.identity(sshd), &scene, &|_| Ok(()));
        assert_eq!(lines, [""; 0]);
        assert!(!self.phones.file().exists());
        result.unwrap_err()
    }

    fn redeem(&self, id: &str, input: &str, clock: &Clock<'_>) -> (Vec<Value>, Result<(), String>) {
        let PhoneCommand::Redeem(redeem) = parse(&["redeem", id]).unwrap() else {
            panic!("not redeem")
        };
        let mut lines = Vec::new();
        let result = redeem.redeem(&self.phones, input.as_bytes(), clock, &mut |line| lines.push(line));
        (lines, result.map_err(message))
    }

    /// A redeem that waits for the host, which does `pause` at each look.
    fn redeem_waiting(&self, pause: &dyn Fn(Uuid)) -> (Vec<Value>, Result<(), String>) {
        let id = self.install(true);
        let clock = Clock {
            now: &|| START,
            pause: &|| pause(id),
        };
        self.redeem(&id.to_string(), &request(KEY), &clock)
    }

    fn list(&self, json: bool) -> Vec<String> {
        List { json }.lines(&self.phones, Some(&self.book())).unwrap()
    }

    fn book(&self) -> PushBook {
        PushBook::new(&self.root.path().join("state"))
    }

    fn push(&self, key: &str, clear: bool, input: &str) -> Result<String, String> {
        let push = Push {
            key: key.to_owned(),
            clear,
        };
        let line = push.line(&self.phones, Some(&self.book()), input.as_bytes());
        line.map_err(message)
    }

    /// What `phone list --json` says of the alerts of each phone.
    fn alerted(&self) -> Vec<bool> {
        let phones: Value = serde_json::from_str(&self.list(true)[0]).unwrap();
        let phones = phones.as_array().unwrap().iter();
        phones.map(|phone| phone["push"].as_bool().unwrap()).collect()
    }

    fn remove(&self, phone: &str) -> Result<Vec<String>, String> {
        let remove = Remove {
            phone: phone.to_owned(),
        };
        remove.lines(&self.phones).map_err(message)
    }
}

/// `user` of a host whose home and sshd are under `root`.
fn identity(user: &str, root: &std::path::Path, sshd: Sshd) -> HostIdentity {
    HostIdentity::new(user, root.join("home"), root.join("etc")).running(move |argv| sshd.answer(argv))
}

fn message(failure: Failure) -> String {
    match failure {
        Failure::Local(message) => message,
        other => format!("{other:?}"),
    }
}

fn request(key: &str) -> String {
    json!({"key": key, "name": "Pocket"}).to_string()
}

fn parse(argv: &[&str]) -> Result<PhoneCommand, String> {
    let command_line = ["ngtermctl", "phone"].iter().chain(argv).copied();
    let parsed = Ngtermctl::try_parse_from(command_line).map_err(|error| error.to_string())?;
    parsed.command.validate()?;
    match parsed.command {
        Command::Phone(group) => Ok(group.command),
        _ => panic!("not a phone command"),
    }
}

fn pair(arguments: &[&str]) -> super::pair::Pair {
    let argv: Vec<&str> = ["pair"].iter().chain(arguments).copied().collect();
    match parse(&argv).unwrap() {
        PhoneCommand::Pair(pair) => pair,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_phone_is_added_only_once_the_host_agrees() {
    let host = Host::new();
    let left = Cell::new(Duration::ZERO);
    let (lines, result) = host.pair(&Scene {
        arguments: &[],
        during_wait: &|clock| {
            clock.set(clock.get() + 60);
            host.ask(host.invite_id(), KEY, "Pocket", clock.get());
            assert_eq!(host.names(), [""; 0]);
        },
        answer: &|within| {
            left.set(within);
            assert_eq!(host.names(), [""; 0]);
            Some(" Y \r".to_owned())
        },
    });
    assert_eq!(result, Ok(()));
    assert!(lines[0].starts_with("\u{1b}[30;47m"));
    assert!(lines.contains(&"It connects to box.ts.net port 2222 as me.".to_owned()));
    let needs = format!("It needs version {} or later of the app.", env!("CARGO_PKG_VERSION"));
    assert!(lines[1].ends_with(&needs), "{}", lines[1]);
    assert!(!lines.iter().any(|line| line.contains("ngterm://")));
    assert!(lines.contains(&"Pocket asks to pair. Check that the phone shows 482 913.".to_owned()));
    assert_eq!(left.get(), Duration::from_secs(CONFIRM_WINDOW.unsigned_abs()));
    assert_eq!(lines.last().unwrap(), "added Pocket");
    assert_eq!(host.names(), ["Pocket"]);
    assert!(!host.text().contains("ngterm-pairing") && !host.text().contains("ngterm-confirm"));
}

#[test]
fn a_decline_and_no_answer_add_nothing() {
    for (answer, last) in [
        (Some("n"), "declined: Pocket was not added"),
        (Some(""), "declined: Pocket was not added"),
        (None, "no answer: Pocket was not added"),
    ] {
        let host = Host::new();
        let (lines, result) = host.pair(&Scene {
            arguments: &[],
            during_wait: &|clock| host.ask(host.invite_id(), KEY, "Pocket", clock.get()),
            answer: &|_| answer.map(str::to_owned),
        });
        assert_eq!((lines.last().unwrap().as_str(), result), (last, Ok(())));
        assert_eq!(host.text(), "");
    }
}

#[test]
fn a_question_that_cannot_be_asked_adds_nothing() {
    let host = Host::new();
    let context = Context {
        identity: host.identity(SSHD),
        phones: host.phones.clone(),
        redeemer: REDEEMER.to_owned(),
        now: &|| START,
        wait: &|| host.ask(host.invite_id(), KEY, "Pocket", START),
        interrupted: &|_| Ok(()),
        ask: &|_, _| Err(std::io::Error::other("no console")),
    };
    let result = pair(&[]).pair(&context, &mut |_| {}).map_err(message);
    assert_eq!(result, Err("cannot ask to confirm Pocket: no console".to_owned()));
    assert_eq!(host.text(), "");
}

/// `press` types a key and Return at `terminal`, and returns when a read can take them.
fn only_what_is_typed_after_the_question_answers(terminal: std::fs::File, press: &dyn Fn(u8)) {
    press(b'y');
    let answer = ask(terminal, &mut || press(b'n'), Duration::from_secs(10)).unwrap();
    assert_eq!(answer.as_deref().map(str::trim_end), Some("n"));
}

#[test]
fn an_input_that_is_no_terminal_is_not_asked() {
    let input = tempfile::tempfile().unwrap();
    assert!(ask(input, &mut || panic!("asked"), Duration::ZERO).is_err());
}

#[cfg(unix)]
#[test]
fn a_terminal_drops_what_was_typed_and_keeps_what_comes_after() {
    use std::io::Write as _;
    use std::os::fd::AsRawFd as _;

    let (keyboard, terminal) = crate::local::stdin_probe::terminal();
    let keyboard = std::fs::File::from(keyboard);
    let input = terminal.as_raw_fd();
    only_what_is_typed_after_the_question_answers(terminal.into(), &|key| {
        (&keyboard).write_all(&[key, b'\n']).unwrap();
        let mut readable = libc::pollfd {
            fd: input,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the one entry is a live local.
        assert_eq!(unsafe { libc::poll(&raw mut readable, 1, 10_000) }, 1);
    });
}

/// Set in the environment of a probe's process, to the file or the directory it works on.
const PROBE: &str = "NGTERMCTL_TEST_PHONE_PROBE";

/// Runs the test `probe` in a copy of this binary in a console of its own, since the console is the process's.
#[cfg(windows)]
fn in_its_own_console(probe: &str, file: &std::path::Path) -> std::process::Output {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;
    std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            &format!("phone::tests::{probe}"),
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(PROBE, file)
        .creation_flags(CREATE_NEW_CONSOLE)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

#[cfg(windows)]
#[test]
fn ctrl_c_runs_the_cleanup_to_its_end_and_then_ends_the_process() {
    let root = tempfile::tempdir().unwrap();
    let cleaned = root.path().join("cleaned");
    let output = in_its_own_console("the_interrupt_probe", &cleaned);
    assert_eq!(output.status.code(), Some(130), "{output:?}");
    assert!(cleaned.exists(), "{output:?}");
}

/// Not a test of its own: the one above runs it; without [`PROBE`], nothing.
#[cfg(windows)]
#[test]
fn the_interrupt_probe() {
    use windows_sys::Win32::System::Console::{CTRL_C_EVENT, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler};
    let Some(cleaned) = std::env::var_os(PROBE) else {
        return;
    };
    // a process that inherits an ignored Ctrl-C never gets one
    // SAFETY: the call takes no pointer.
    assert_ne!(unsafe { SetConsoleCtrlHandler(None, 0) }, 0);
    super::pair::on_interrupt(Box::new(move || {
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(&cleaned, "").unwrap();
    }))
    .unwrap();
    // SAFETY: the call takes no pointer; group 0 is this console's processes.
    assert_ne!(unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) }, 0);
    std::thread::sleep(Duration::from_secs(30));
    panic!("Ctrl-C did not end the process");
}

#[cfg(windows)]
#[test]
fn a_terminal_drops_what_was_typed_and_keeps_what_comes_after() {
    let output = in_its_own_console("the_typed_answer_probe", std::path::Path::new("unused"));
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(printed.contains("the typed answer probe ran"), "{printed}");
}

/// Not a test of its own: the one above runs it; without [`PROBE`], nothing.
#[cfg(windows)]
#[test]
fn the_typed_answer_probe() {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::System::Console::{INPUT_RECORD, KEY_EVENT, WriteConsoleInputW};
    if std::env::var_os(PROBE).is_none() {
        return;
    }
    let console = || {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("CONIN$")
            .unwrap()
    };
    let keyboard = console();
    only_what_is_typed_after_the_question_answers(console(), &|key| {
        let records = [key, b'\r'].map(|key| {
            let mut record = INPUT_RECORD {
                EventType: u16::try_from(KEY_EVENT).unwrap(),
                ..INPUT_RECORD::default()
            };
            record.Event.KeyEvent.bKeyDown = 1;
            record.Event.KeyEvent.wRepeatCount = 1;
            record.Event.KeyEvent.wVirtualKeyCode = u16::from(key.to_ascii_uppercase());
            record.Event.KeyEvent.uChar.UnicodeChar = u16::from(key);
            record
        });
        let mut written = 0;
        // SAFETY: the handle is the console's input, `records` two live records and `written` a writable `u32`.
        let ok = unsafe { WriteConsoleInputW(keyboard.as_raw_handle(), records.as_ptr(), 2, &raw mut written) };
        assert_ne!(ok, 0);
        assert_eq!(written, 2);
    });
    println!("the typed answer probe ran");
}

/// `phone pair` on a terminal in a process of its own, since a signal ends the process.
#[cfg(unix)]
struct Pairing {
    process: std::process::Child,
    keyboard: std::fs::File,
    shown: std::sync::mpsc::Receiver<String>,
}

#[cfg(unix)]
impl Pairing {
    /// Starts it on `host` and returns once its code shows.
    fn start(host: &Host) -> Self {
        use std::io::BufRead as _;
        let (keyboard, terminal) = crate::local::stdin_probe::terminal();
        let mut process = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "phone::tests::the_pairing_probe",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PROBE, host.root.path())
            .stdin(terminal)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let output = std::io::BufReader::new(process.stdout.take().unwrap());
        let (sender, shown) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let _ = sender.send(line);
            }
        });
        let pairing = Self {
            process,
            keyboard: keyboard.into(),
            shown,
        };
        pairing.wait_for("Ctrl-C cancels it.");
        pairing
    }

    /// Reads up to the line that has `text`.
    fn wait_for(&self, text: &str) {
        let shown = || self.shown.recv_timeout(Duration::from_secs(30));
        while !shown().expect(text).contains(text) {}
    }
}

#[cfg(unix)]
impl Drop for Pairing {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[cfg(unix)]
#[test]
fn a_y_typed_at_the_terminal_adds_the_phone_that_used_the_code() {
    use std::io::Write as _;

    let host = Host::new();
    let mut pairing = Pairing::start(&host);
    host.ask(host.invite_id(), KEY, "Pocket", now());
    pairing.wait_for("Pocket asks to pair. Check that the phone shows 482 913.");
    pairing.wait_for("Add it?");
    assert_eq!(host.names(), [""; 0]);
    pairing.keyboard.write_all(b"y\n").unwrap();
    pairing.wait_for("added Pocket");
    assert!(pairing.process.wait().unwrap().success());
    assert_eq!(host.names(), ["Pocket"]);
}

#[cfg(unix)]
#[test]
fn ctrl_c_a_hangup_and_a_stop_take_the_code_back_and_end_the_process() {
    for signal in [libc::SIGINT, libc::SIGHUP, libc::SIGTERM] {
        let host = Host::new();
        let mut pairing = Pairing::start(&host);
        assert!(host.invite_id().is_some());
        let process = i32::try_from(pairing.process.id()).unwrap();
        // SAFETY: the process is this test's own child, which nothing has waited for yet.
        assert_eq!(unsafe { libc::kill(process, signal) }, 0);
        assert_eq!(pairing.process.wait().unwrap().code(), Some(130), "signal {signal}");
        assert_eq!(host.text(), "", "signal {signal}");
    }
}

/// Not a test of its own: [`Pairing`] runs it; without [`PROBE`], nothing.
#[cfg(unix)]
#[test]
fn the_pairing_probe() {
    let Some(root) = std::env::var_os(PROBE).map(PathBuf::from) else {
        return;
    };
    let identity = identity("me", &root, SSHD);
    let phones = AuthorizedPhones::new(identity.keys_file().to_owned());
    pair(&[]).execute(identity, phones).map_err(message).unwrap();
}

#[test]
fn a_code_too_long_to_draw_is_taken_back() {
    let host = Host::new();
    let scene = Scene {
        arguments: &[],
        during_wait: &|_| panic!("a code was shown"),
        answer: &|_| None,
    };
    let long = identity(&"m".repeat(3000), host.root.path(), SSHD);
    let (lines, result) = host.pair_with(long, &scene, &|_| {
        assert!(host.invite_id().is_some());
        Ok(())
    });
    let refusal = "cannot draw the pairing code as a QR code".to_owned();
    assert_eq!((lines, result), (Vec::new(), Err(refusal)));
    assert_eq!(host.text(), "");
}

#[test]
fn ctrl_c_takes_back_the_code_and_the_request() {
    let host = Host::new();
    let cleanup = RefCell::new(None);
    let interrupted = |run: Box<dyn Fn() + Send + Sync>| {
        cleanup.replace(Some(run));
        Ok(())
    };
    let interrupt = || cleanup.borrow().as_ref().unwrap()();
    let (lines, result) = host.pair_with(
        host.identity(SSHD),
        &Scene {
            arguments: &[],
            during_wait: &|_| {
                assert!(host.invite_id().is_some());
                interrupt();
                assert_eq!(host.text(), "");
            },
            answer: &|_| None,
        },
        &interrupted,
    );
    assert_eq!(
        (lines.last().unwrap().as_str(), result),
        ("the code ended without adding a phone", Ok(()))
    );

    let (_, result) = host.pair_with(
        host.identity(SSHD),
        &Scene {
            arguments: &[],
            during_wait: &|clock| host.ask(host.invite_id(), KEY, "Pocket", clock.get()),
            answer: &|_| {
                assert!(host.text().contains("ngterm-confirm"));
                interrupt();
                assert_eq!(host.text(), "");
                Some("y".to_owned())
            },
        },
        &interrupted,
    );
    assert_eq!(
        result,
        Err("the phone's request is no longer waiting; show a new code".to_owned())
    );
    assert_eq!(host.names(), [""; 0]);
}

#[test]
fn a_pairing_that_cannot_catch_ctrl_c_takes_its_code_back() {
    let host = Host::new();
    let scene = Scene {
        arguments: &[],
        during_wait: &|_| panic!("a code was shown"),
        answer: &|_| None,
    };
    let (lines, result) = host.pair_with(host.identity(SSHD), &scene, &|_| {
        Err(std::io::Error::other("no signals"))
    });
    assert_eq!((lines, result), (Vec::new(), Err("no signals".to_owned())));
    assert_eq!(host.text(), "");
}

#[test]
fn a_keys_file_that_goes_bad_ends_the_pairing() {
    let host = Host::new();
    let (_, result) = host.pair(&Scene {
        arguments: &[],
        during_wait: &|_| {
            std::fs::remove_file(host.phones.file()).unwrap();
            std::fs::create_dir(host.phones.file()).unwrap();
        },
        answer: &|_| None,
    });
    assert!(result.unwrap_err().starts_with("cannot read "));
}

#[test]
fn an_answer_is_one_whole_line_within_the_limit() {
    let long = format!("y{}x\n", " ".repeat(80));
    for (typed, answer) in [
        ("y\n", Some("y")),
        (" Yes \nmore\n", Some(" Yes ")),
        ("y", None),
        ("", None),
        (long.as_str(), None),
    ] {
        let input = std::io::Cursor::new(typed.to_owned());
        assert_eq!(read_answer(input, Duration::from_secs(5)).as_deref(), answer, "{typed}");
    }
}

/// An input that nothing arrives on.
struct Silent;

impl std::io::Read for Silent {
    fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
        std::thread::sleep(Duration::from_secs(60));
        Ok(0)
    }
}

#[test]
fn a_silent_input_ends_at_its_deadline() {
    let started = Instant::now();
    assert_eq!(read_answer(Silent, Duration::from_millis(100)), None);
    let refusal = read_request(Silent, Duration::from_millis(100)).map_err(message);
    assert_eq!(refusal, Err("the phone did not end its request in time".to_owned()));
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn show_code_prints_the_code_with_its_login() {
    let host = Host::new();
    let (lines, _) = host.pair(&Scene {
        arguments: &["--show-code", "--address", "10.0.0.7", "--port", "2022"],
        during_wait: &|clock| host.ask(host.invite_id(), KEY, "P", clock.get()),
        answer: &|_| None,
    });
    let codes: Vec<_> = lines.iter().filter(|line| line.starts_with("ngterm://")).collect();
    let [code] = codes[..] else { panic!("{codes:?}") };
    let code = PairingCode::parse(code).unwrap();
    assert_eq!(
        (code.host.as_str(), code.port, code.user.as_str()),
        ("10.0.0.7", 2022, "me")
    );
    assert_eq!(
        code.fingerprints,
        ["SHA256:dTEKDfmJZpthrLChtXnKhYI+2SfZtOdsqHwooHJMoTk"]
    );
    assert_eq!(code.invite_seed.unwrap().bytes()[..3], [0x2d, 0x06, 0xb8]);
    assert!(code.confirm);
}

#[test]
fn an_unused_code_goes_when_it_expires() {
    let host = Host::new();
    let waits = Cell::new(0);
    let (_, result) = host.pair(&Scene {
        arguments: &[],
        during_wait: &|clock| {
            waits.set(waits.get() + 1);
            clock.set(clock.get() + 100);
        },
        answer: &|_| None,
    });
    assert_eq!(
        result,
        Err("the pairing code expired; run ngtermctl phone pair again".to_owned())
    );
    assert_eq!((waits.get(), host.text()), (3, String::new()));
}

#[test]
fn a_phone_that_uses_the_code_just_before_its_deadline_counts() {
    let host = Host::new();
    let (lines, _) = host.pair(&Scene {
        arguments: &[],
        during_wait: &|clock| {
            host.ask(host.invite_id(), KEY, "Late", clock.get() + LIFETIME - 1);
            clock.set(clock.get() + LIFETIME);
        },
        answer: &|_| Some("yes".to_owned()),
    });
    assert_eq!(lines.last().unwrap(), "added Late");
}

#[test]
fn a_phone_already_added_uses_the_code_up() {
    let host = Host::new();
    host.add(KEY, "Pocket");
    let (lines, _) = host.pair(&Scene {
        arguments: &[],
        during_wait: &|clock| host.ask(host.invite_id(), KEY, "Again", clock.get()),
        answer: &|_| panic!("nothing to confirm"),
    });
    assert_eq!(lines.last().unwrap(), "the code ended without adding a phone");
    assert_eq!(host.names(), ["Pocket"]);
}

#[test]
fn a_phone_added_by_another_code_during_the_question_is_already_added() {
    let host = Host::new();
    let (lines, _) = host.pair(&Scene {
        arguments: &[],
        during_wait: &|clock| host.ask(host.invite_id(), KEY, "Pocket", clock.get()),
        answer: &|_| {
            host.add(KEY, "Other");
            Some("y".to_owned())
        },
    });
    assert_eq!(lines.last().unwrap(), "Other was already added");
}

#[test]
fn no_code_shows_where_its_login_could_do_more_or_a_phone_could_not_log_in() {
    let host = Host::new();
    assert_eq!(
        host.refusal(Sshd {
            force_command: "/usr/libexec/sftp-server",
            ..SSHD
        }),
        "no pairing code: sshd runs ForceCommand /usr/libexec/sftp-server for me, which would replace the pairing \
         login's own command"
    );
    let keys_file = host.refusal(Sshd {
        keys_file: "/etc/ssh/keys/%u",
        ..SSHD
    });
    assert!(
        keys_file.starts_with("no pairing code: sshd reads AuthorizedKeysFile /etc/ssh/keys/%u for me, not "),
        "{keys_file}"
    );
    assert_eq!(
        host.refusal(Sshd { tunnel: "yes", ..SSHD }),
        "no pairing code: sshd allows tunnel forwarding (PermitTunnel) for me, which the pairing login could use"
    );
    assert_eq!(
        host.refusal(Sshd {
            matching: false,
            ..SSHD
        }),
        "no pairing code: sshd did not report me's settings for port 2222, which pairing needs to confirm the code's \
         login can run only its own command: /etc/ssh/sshd_config.d/50-cloud-init.conf: Permission denied; run `sshd -G \
         -T -C user=me,lport=2222` with administrator rights and write what it prints to a file. Then run phone pair \
         again with the same options, but with that file as --sshd-config. Make a new file for another address or port, \
         and after each change of sshd's config"
    );
    assert_eq!(
        host.refusal(Sshd {
            listening: false,
            ..SSHD
        }),
        "no pairing code: no ssh server answered at box.ts.net port 2222"
    );
}

#[test]
fn a_config_that_nobody_here_can_read_gives_a_port_only_if_the_user_did() {
    let host = Host::new();
    let refusal = |arguments: &[&str]| {
        let identity = host.identity(SSHD).running(|argv| match argv[0].as_str() {
            "sshd" => Some(RemoteCommandResult {
                status: 255,
                stdout: String::new(),
                stderr: "/etc/ssh/sshd_config: Permission denied\n".to_owned(),
            }),
            _ => SSHD.answer(argv),
        });
        let scene = Scene {
            arguments,
            during_wait: &|_| panic!("a code was shown"),
            answer: &|_| None,
        };
        host.pair_with(identity, &scene, &|_| Ok(())).1.unwrap_err()
    };
    assert_eq!(
        refusal(&[]),
        "no pairing code: sshd did not report me's settings, which pairing needs to confirm the code's login can run \
         only its own command: /etc/ssh/sshd_config: Permission denied; run `sshd -G -T -C user=me` with administrator \
         rights and write what it prints to a file. If it says that lport is missing, run phone pair with --port and \
         the port of sshd first, and use the command that it gives. Then run phone pair again with the same options, \
         but with that file as --sshd-config. Make a new file for another address or port, and after each change of \
         sshd's config"
    );
    let given = refusal(&["--port", "2200"]);
    assert!(given.contains("settings for port 2200,"), "{given}");
    assert!(given.contains("`sshd -G -T -C user=me,lport=2200`"), "{given}");
    assert!(!given.contains("lport is missing"), "{given}");
}

#[test]
fn a_default_address_that_is_a_bare_name_comes_with_a_way_out() {
    let hint = "If the phone cannot find box, run this again with --address and an IP address of this host.";
    for (arguments, name, hinted) in [
        (&[][..], "box.", true),
        (&[][..], "box.ts.net.", false),
        (&["--address", "box"][..], "box.", false),
    ] {
        let host = Host::new();
        let identity = host.identity(SSHD).running(move |argv| match argv[0].as_str() {
            "tailscale" => printed(&json!({"Self": {"DNSName": name}}).to_string()),
            _ => SSHD.answer(argv),
        });
        let scene = Scene {
            arguments,
            during_wait: &|clock| clock.set(START + LIFETIME),
            answer: &|_| None,
        };
        let (lines, _) = host.pair_with(identity, &scene, &|_| Ok(()));
        assert_eq!(
            lines.iter().any(|line| line == hint),
            hinted,
            "{arguments:?} {name}: {lines:?}"
        );
    }
}

#[test]
fn a_failed_ssh_keygen_or_an_unusable_path_gives_no_code() {
    let host = Host::new();
    let scene = Scene {
        arguments: &[],
        during_wait: &|_| panic!("a code was shown"),
        answer: &|_| None,
    };
    let identity = host.identity(SSHD).running(|argv| match argv[0].as_str() {
        "ssh-keygen" => None,
        _ => SSHD.answer(argv),
    });
    let (_, result) = host.pair_with(identity, &scene, &|_| Ok(()));
    assert_eq!(
        result,
        Err("no pairing code: ssh-keygen could not make a pairing key".to_owned())
    );
    let context = Context {
        identity: host.identity(SSHD),
        phones: host.phones.clone(),
        redeemer: "/it's/ngtermctl".to_owned(),
        now: &|| START,
        wait: &|| {},
        interrupted: &|_| Ok(()),
        ask: &|_, _| Ok(None),
    };
    let result = pair(&[]).pair(&context, &mut |_| {}).map_err(message);
    assert_eq!(
        result,
        Err("no pairing code: cannot use /it's/ngtermctl in an authorized_keys command".to_owned())
    );
}

#[test]
fn the_named_sshd_and_config_give_the_policy() {
    let host = Host::new();
    let path = |name: &str| -> PathBuf { host.root.path().join(name) };
    ngterm_host::fakes::write_executable(&path("sshd"), "").unwrap();
    std::fs::write(path("sshd_config"), "Port 2222\n").unwrap();
    let (program, config) = (
        path("sshd").display().to_string(),
        path("sshd_config").display().to_string(),
    );
    let config_only = ["--sshd-config", &config];
    let both = ["--sshd", &program, "--sshd-config", &config];
    for (arguments, expected) in [
        (&config_only[..], format!("sshd -f {config}")),
        (&both[..], format!("{program} -f {config}")),
    ] {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let queries = Arc::clone(&asked);
        let forced = Sshd {
            force_command: "/sftp",
            ..SSHD
        };
        let identity = host.identity(SSHD).running(move |argv| {
            if argv[0].ends_with("sshd") {
                queries.lock().unwrap().push(argv[..3].join(" "));
            }
            forced.answer(argv)
        });
        let scene = Scene {
            arguments,
            during_wait: &|_| panic!("a code was shown"),
            answer: &|_| None,
        };
        let (_, result) = host.pair_with(identity, &scene, &|_| Ok(()));
        assert!(result.unwrap_err().contains("ForceCommand /sftp"));
        let asked = asked.lock().unwrap();
        assert!(
            !asked.is_empty() && asked.iter().all(|query| *query == expected),
            "{asked:?}"
        );
    }
}

#[test]
fn a_qr_code_is_square_in_a_light_border() {
    let rows: Vec<String> = terminal_qr("ngterm://host?h=a&u=b&fp=SHA256%3Ax")
        .unwrap()
        .iter()
        .map(|row| {
            let row = row.strip_prefix("\u{1b}[30;47m").unwrap();
            row.strip_suffix("\u{1b}[0m").unwrap().to_owned()
        })
        .collect();
    let width = rows[0].chars().count();
    assert!(rows.iter().all(|row| row.chars().count() == width));
    assert_eq!(rows.len(), width.div_ceil(2));
    let light = |row: &String| row.chars().all(|c| c == ' ');
    assert!(rows[..2].iter().all(light) && rows[rows.len() - 2..].iter().all(light));
    assert!(rows[2].starts_with("    █▀▀▀▀▀█ "), "{}", rows[2]);
    assert_eq!(terminal_qr(&"x".repeat(5000)), None);
}

#[test]
fn redeem_prints_the_phone_it_added_one_time() {
    let host = Host::new();
    let id = host.install(false).to_string();
    let clock = Clock {
        now: &|| START,
        pause: &|| panic!("nothing to wait for"),
    };
    let (lines, result) = host.redeem(&id, &request(KEY), &clock);
    let paired = host.phones.list().unwrap()[0].paired.clone();
    assert_eq!(result, Ok(()));
    assert_eq!(
        lines,
        [json!({"added": true, "phone": {"id": id, "name": "Pocket", "paired": paired}})]
    );
    let (lines, result) = host.redeem(&id, &request(OTHER_KEY), &clock);
    assert_eq!(lines, [Value::Null; 0]);
    assert_eq!(
        result,
        Err("this pairing code was already used or cancelled; show a new one".to_owned())
    );
    let (lines, _) = host.redeem(&host.install(true).to_string(), &request(KEY), &clock);
    assert_eq!((lines.len(), &lines[0]["added"]), (1, &json!(false)));
}

#[test]
fn redeem_prints_the_digits_then_the_phone_the_host_confirmed() {
    let host = Host::new();
    let (lines, result) = host.redeem_waiting(&|id| {
        host.phones.confirm(id, || START).unwrap();
    });
    assert_eq!((lines.len(), result), (2, Ok(())));
    assert_eq!(lines[0]["confirm"].as_str().unwrap().len(), 6);
    assert_eq!(lines[0]["expires"], START + CONFIRM_WINDOW);
    assert_eq!(
        (&lines[1]["added"], &lines[1]["phone"]["name"]),
        (&json!(true), &json!("Pocket"))
    );
}

#[test]
fn redeem_reports_a_decline_and_fails() {
    let host = Host::new();
    let (lines, result) = host.redeem_waiting(&|id| {
        host.phones.decline(id).unwrap();
    });
    assert_eq!(lines[1], json!({"added": false, "confirmed": false}));
    assert!(result.unwrap_err().starts_with("Exit"));
    assert_eq!(host.names(), [""; 0]);
}

#[test]
fn redeem_declines_a_request_that_nobody_answers() {
    let host = Host::new();
    let id = host.install(true).to_string();
    let (now, pauses) = (Cell::new(START), Cell::new(0));
    let clock = Clock {
        now: &|| now.get(),
        pause: &|| {
            pauses.set(pauses.get() + 1);
            now.set(now.get() + 30);
        },
    };
    let (lines, result) = host.redeem(&id, &request(KEY), &clock);
    assert_eq!(pauses.get(), 5);
    assert_eq!(lines[1]["confirmed"], false);
    assert!(result.is_err());
    assert_eq!(host.text(), "");
}

#[test]
fn a_key_that_ngterm_adds_while_the_request_waits_ends_it_as_already_added() {
    let host = Host::new();
    let (lines, result) = host.redeem_waiting(&|id| {
        host.add(KEY, "Other");
        host.phones.confirm(id, || START).unwrap();
    });
    assert_eq!(result, Ok(()));
    assert_eq!(
        (&lines[1]["added"], &lines[1]["phone"]["name"]),
        (&json!(false), &json!("Other"))
    );
}

#[test]
fn redeem_refuses_a_bad_id_request_or_key() {
    let host = Host::new();
    let id = Uuid::new_v4().to_string();
    let padded = request(KEY) + &" ".repeat(8192);
    let expected = r#"expected {"key": ..., "name": ...} on stdin"#;
    for (id, input, refusal) in [
        ("not-a-uuid", request(KEY), "not an invite id: not-a-uuid"),
        (&id, "{".to_owned(), expected),
        (&id, r#"{"key": "k"}"#.to_owned(), expected),
        (&id, padded, "the request is over 8192 bytes"),
        (
            &id,
            request("ssh-rsa AAAA"),
            "ssh-rsa keys are not installed; an ngterm phone key is ssh-ed25519 or ecdsa-sha2-nistp256",
        ),
    ] {
        let clock = Clock {
            now: &|| START,
            pause: &|| {},
        };
        assert_eq!(host.redeem(id, &input, &clock), (Vec::new(), Err(refusal.to_owned())));
    }
}

#[test]
fn a_request_is_read_to_its_end_and_no_further_than_the_limit() {
    let read = |input: Vec<u8>| read_request(std::io::Cursor::new(input), Duration::from_secs(5)).unwrap();
    assert_eq!(read(b"{}".to_vec()), b"{}");
    assert_eq!(read(vec![b' '; 100_000]).len(), 8193);
}

#[test]
fn list_shows_names_days_and_ids() {
    let host = Host::new();
    assert_eq!(host.list(false), ["no phones"]);
    assert_eq!(host.list(true), ["[]"]);
    host.add(KEY, "A");
    host.add(OTHER_KEY, "B");
    let phones = host.phones.list().unwrap();
    let lines: Vec<String> = phones
        .iter()
        .map(|phone| format!("{}  paired {}  {}", phone.name, phone.paired, phone.id))
        .collect();
    assert_eq!(host.list(false), lines);
    let read: Value = serde_json::from_str(&host.list(true)[0]).unwrap();
    let expected: Vec<Value> = phones
        .iter()
        .map(|phone| json!({"id": phone.id, "name": phone.name, "paired": phone.paired, "push": false}))
        .collect();
    assert_eq!(read, Value::from(expected));
}

#[test]
fn push_files_the_registration_of_a_paired_phone_and_clear_drops_it() {
    let host = Host::new();
    host.add(KEY, "A");
    host.add(OTHER_KEY, "B");
    let registrations = || host.book().entries().unwrap().into_values().collect::<Vec<_>>();
    assert_eq!(host.alerted(), [false, false]);
    assert_eq!(host.push(KEY, false, "c2VhbGVk-reg_1\n").unwrap(), r#"{"push":true}"#);
    assert_eq!(host.alerted(), [true, false]);
    assert_eq!(registrations(), ["c2VhbGVk-reg_1"]);
    assert_eq!(host.push(KEY, false, "c2VhbGVk-reg_2").unwrap(), r#"{"push":true}"#);
    assert_eq!(registrations(), ["c2VhbGVk-reg_2"]);
    assert_eq!(host.push(KEY, true, "").unwrap(), r#"{"push":false}"#);
    assert_eq!(host.alerted(), [false, false]);
}

#[test]
fn push_refuses_a_key_that_is_not_paired_and_an_input_that_is_no_registration() {
    let host = Host::new();
    host.add(KEY, "A");
    let refused = |key: &str, input: &str| host.push(key, false, input).unwrap_err();
    assert_eq!(refused(OTHER_KEY, "reg"), "no paired phone has this key");
    assert_eq!(
        refused(KEY, "not a registration"),
        "the registration is not a relay registration"
    );
    assert_eq!(refused(KEY, &"x".repeat(4097)), "the registration is over 4096 bytes");
    assert_eq!(
        refused("ssh-ed25519", "reg"),
        PhoneKey::parse("ssh-ed25519").unwrap_err().to_string()
    );
    assert!(host.book().entries().unwrap().is_empty());
}

#[test]
fn a_build_that_sends_no_alerts_takes_no_registration_and_lists_none() {
    let host = Host::new();
    host.add(KEY, "A");
    host.push(KEY, false, "reg").unwrap();
    for clear in [false, true] {
        let push = Push {
            key: KEY.to_owned(),
            clear,
        };
        let refusal = push.line(&host.phones, None, &b"reg"[..]).map_err(message);
        assert_eq!(refusal.unwrap_err(), "phone alerts are not available in this build");
    }
    let list = List { json: true }.lines(&host.phones, None).unwrap();
    assert!(list[0].contains(r#""push":false"#), "{list:?}");
}

#[test]
fn remove_takes_an_id_or_a_name_that_one_phone_has() {
    let host = Host::new();
    host.add(KEY, "Twin");
    host.add(OTHER_KEY, "Twin");
    let ids: Vec<String> = host
        .phones
        .list()
        .unwrap()
        .iter()
        .map(|phone| phone.id.to_string())
        .collect();
    assert_eq!(
        host.remove("Twin"),
        Err(format!(
            "several phones are named Twin; remove one by id: {}",
            ids.join(", ")
        ))
    );
    assert_eq!(host.remove("Nobody"), Err("no phone Nobody".to_owned()));
    let unknown = Uuid::new_v4().to_string();
    assert_eq!(host.remove(&unknown), Err(format!("no phone {unknown}")));
    assert_eq!(host.remove(&ids[0].to_uppercase()), Ok(vec!["removed Twin".to_owned()]));
    assert_eq!(host.remove("Twin"), Ok(vec!["removed Twin".to_owned()]));
    assert_eq!(host.names(), [""; 0]);
}

#[test]
fn remove_warns_when_the_key_stays_on_another_line() {
    let host = Host::new();
    host.add(KEY, "Pocket");
    std::fs::write(host.phones.file(), format!("{}{KEY}\n", host.text())).unwrap();
    let file = host.phones.file().display();
    assert_eq!(
        host.remove("Pocket"),
        Ok(vec![
            "removed Pocket".to_owned(),
            format!("its key is still in {file} on a line ngterm did not write, so it can still log in"),
        ])
    );
}

#[test]
fn upgrade_says_whether_the_line_changed_and_refuses_an_unknown_key() {
    let host = Host::new();
    host.add(KEY, "Pocket");
    let upgrade = |key: &str| {
        let upgrade = Upgrade { key: key.to_owned() };
        upgrade.line(&host.phones).map_err(message)
    };
    assert_eq!(upgrade(KEY), Ok("current".to_owned()));
    let text = host.text();
    let (_, rest) = text.split_once(' ').unwrap();
    std::fs::write(host.phones.file(), format!("restrict,pty {rest}")).unwrap();
    assert_eq!(upgrade(KEY), Ok("changed".to_owned()));
    assert_eq!(host.text(), text);
    assert_eq!(upgrade(OTHER_KEY), Err("this key is not a paired phone's".to_owned()));
    assert_eq!(
        upgrade("x"),
        Err("the key must be ssh-ed25519 or ecdsa-sha2-nistp256, the key, and at most a comment".to_owned())
    );
}

#[test]
fn pair_refuses_a_port_address_or_file_that_cannot_work() {
    let refusal = |option: &str, value: &str| parse(&["pair", option, value]).map(drop);
    for port in ["1", "65535"] {
        assert_eq!(refusal("--port", port), Ok(()), "{port}");
    }
    for port in ["0", "65536"] {
        assert_eq!(refusal("--port", port), Err("--port must be 1 to 65535".to_owned()));
    }
    for address in ["-oProxyCommand=x", "a,b", ""] {
        let argument = format!("--address={address}");
        assert_eq!(
            parse(&["pair", &argument]).map(drop),
            Err("--address must be one IP address or DNS name".to_owned())
        );
    }
    let absent = std::env::temp_dir().join("ngterm-no-such-file").display().to_string();
    for (option, value, problem) in [
        ("--sshd", "sshd", "--sshd: the sshd must be an absolute path".to_owned()),
        ("--sshd", &absent, format!("--sshd: {absent} is not an executable file")),
        (
            "--sshd-config",
            "sshd_config",
            "--sshd-config: the sshd config must be an absolute path".to_owned(),
        ),
        (
            "--sshd-config",
            &absent,
            format!("--sshd-config: {absent} cannot be read"),
        ),
    ] {
        assert_eq!(refusal(option, value), Err(problem));
    }
}

#[test]
fn the_phone_commands_are_local_and_need_their_arguments() {
    for argv in [
        &["list", "--socket", "/s"][..],
        &["remove"],
        &["push"],
        &["upgrade"],
        &["redeem"],
        &["pair", "a"],
    ] {
        assert!(parse(argv).is_err(), "{argv:?}");
    }
    assert!(parse(&["push", "--key", "k", "--clear"]).is_ok());
}
