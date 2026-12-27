use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use super::*;
use crate::phones::invite::LIFETIME;
use crate::phones::invite::tests::{PRIVATE_KEY, exited};
use crate::phones::wire::PhoneKey;
use crate::remote::tree::RemoteCommandResult;

const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El";
const PHONE_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIN3E0V3cyG8bXmMEn8VhBoQPkGg8LLbsCxH7mLpg8Z4h";
const NOW: i64 = 1_796_131_200;

/// A host whose system sshd is on port 22 and whose other sshd is on port 2222 at one address.
struct Host {
    root: tempfile::TempDir,
    listening: Arc<AtomicBool>,
    desk: PhoneDesk,
}

impl Host {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let keys = root.path().join("keys");
        std::fs::create_dir(&keys).unwrap();
        std::fs::write(keys.join("ssh_host_ed25519_key.pub"), format!("{HOST_KEY} root@host\n")).unwrap();
        let listening = Arc::new(AtomicBool::new(true));
        let answering = Arc::clone(&listening);
        let identity = HostIdentity::new("me", root.path().join("home"), keys).running(move |argv| {
            let printed = |stdout: String| RemoteCommandResult { stdout, ..exited(0) };
            let config = |port| {
                printed(format!(
                    "port {port}\nauthorizedkeysfile .ssh/authorized_keys\npermittunnel no\n"
                ))
            };
            match argv[0].as_str() {
                "sshd" => Some(config(22)),
                "ssh-keyscan" if answering.load(Ordering::SeqCst) => Some(printed(format!("host {HOST_KEY}\n"))),
                "ssh-keyscan" => Some(exited(1)),
                "ssh-keygen" => {
                    std::fs::write(argv.last()?, PRIVATE_KEY).ok()?;
                    Some(exited(0))
                }
                "tailscale" => Some(printed(r#"{"Self":{"DNSName":"box.tail.net."}}"#.to_owned())),
                _ => Some(config(2222)),
            }
        });
        let desk = PhoneDesk::new(identity, Ok("/opt/ngterm/ngtermctl".to_owned()));
        Self { root, listening, desk }
    }

    fn other_sshd(&self, port: &str) -> PairingSshd {
        let program = self.root.path().join("sshd-other");
        ngterm_host::fakes::write_executable(&program, "").unwrap();
        PairingSshd {
            enabled: true,
            program: program.to_string_lossy().into_owned(),
            port: port.to_owned(),
            ..PairingSshd::default()
        }
    }

    fn issue(&self) -> PairingInvite {
        match self
            .desk
            .invite(&PairingSshd::default(), &endpoint("mac.local", 22), NOW)
        {
            Invitation::Issued(code, invite) => {
                assert!(!code.confirm);
                assert_eq!(code.host, "mac.local");
                invite
            }
            Invitation::Refused(reason) => panic!("{reason}"),
        }
    }

    fn redeem(&self, invite: &PairingInvite) {
        let key = PhoneKey::parse(PHONE_KEY).unwrap();
        self.desk
            .store
            .redeem(invite.id, &key, "Pocket", || NOW, String::new)
            .unwrap();
    }

    fn keys_file(&self) -> PathBuf {
        self.root.path().join("home/.ssh/authorized_keys")
    }

    fn invite_rows(&self) -> usize {
        let text = std::fs::read_to_string(self.keys_file()).unwrap_or_default();
        text.lines().filter(|line| line.contains("phone redeem")).count()
    }
}

fn endpoint(address: &str, port: u16) -> Endpoint {
    Endpoint {
        address: address.to_owned(),
        port,
    }
}

/// The desk of `host` with an ssh-keyscan that connects once for each type, for a while; the most connections open at
/// one time, and all of them.
fn counting_connections(host: &Host) -> (PhoneDesk, Arc<[AtomicUsize; 3]>) {
    let (answering, counts) = (host.desk.system.clone(), Arc::<[AtomicUsize; 3]>::default());
    let counted = Arc::clone(&counts);
    let mut desk = host.desk.clone();
    desk.system = desk.system.running(move |argv| {
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        if argv[0] != "ssh-keyscan" {
            return answering.run(&argv);
        }
        let [open, most, all] = &*counted;
        let types = argv.iter().position(|&word| word == "-t");
        let connections = types.map_or(5, |at| argv[at + 1].split(',').count());
        all.fetch_add(connections, Ordering::SeqCst);
        most.fetch_max(
            open.fetch_add(connections, Ordering::SeqCst) + connections,
            Ordering::SeqCst,
        );
        std::thread::sleep(Duration::from_millis(100));
        open.fetch_sub(connections, Ordering::SeqCst);
        answering.run(&argv)
    });
    (desk, counts)
}

#[test]
fn quick_changes_of_the_address_open_few_connections_to_the_ssh_server() {
    let host = Host::new();
    let (desk, counts) = counting_connections(&host);
    let code = &|address: &str| {
        let issued = desk.invite(&PairingSshd::default(), &endpoint(address, 22), NOW);
        assert!(matches!(issued, Invitation::Issued(..)), "{issued:?}");
    };
    std::thread::scope(|scope| {
        for address in ["mac.local", "box.tail.net", "mac.local"] {
            scope.spawn(move || code(address));
        }
    });
    for _ in 0..5 {
        code("mac.local");
        code("box.tail.net");
    }
    let [_, most, all] = &*counts;
    assert_eq!(all.load(Ordering::SeqCst), 4, "one scan of two types for each address");
    assert!(most.load(Ordering::SeqCst) <= 4);
}

#[test]
fn a_check_that_finds_no_ssh_server_ends_the_codes_for_its_address() {
    let host = Host::new();
    let server = PairingSshd::default();
    let loopback = endpoint("127.0.0.1", 22);
    assert_eq!(host.desk.unanswered(&server), None);
    assert!(matches!(
        host.desk.invite(&server, &loopback, NOW),
        Invitation::Issued(..)
    ));

    host.listening.store(false, Ordering::SeqCst);
    assert_eq!(host.desk.unanswered(&server), Some(loopback.clone()));
    assert_eq!(
        host.desk.invite(&server, &loopback, NOW),
        Invitation::Refused("no ssh server answered at 127.0.0.1 port 22".to_owned())
    );
}

#[test]
fn the_systems_sshd_is_asked_on_loopback() {
    let host = Host::new();
    assert_eq!(host.desk.unanswered(&PairingSshd::default()), None);

    host.listening.store(false, Ordering::SeqCst);
    let silent = host.desk.unanswered(&PairingSshd::default()).unwrap();
    assert_eq!(silent.to_string(), "127.0.0.1 port 22");
}

#[test]
fn another_sshd_is_asked_where_the_dialog_starts_at_the_given_port_or_its_configs() {
    let host = Host::new();
    host.listening.store(false, Ordering::SeqCst);
    for (typed, port) in [("", 2222), ("2200", 2200)] {
        let server = host.other_sshd(typed);
        assert_eq!(host.desk.unanswered(&server), Some(endpoint("box.tail.net", port)));
        let (addresses, offered) = host.desk.endpoints(&server).unwrap();
        assert_eq!((addresses[0].as_str(), offered), ("box.tail.net", port));
    }
}

#[test]
fn an_sshd_that_cannot_be_used_says_why_and_is_not_asked() {
    let host = Host::new();
    host.listening.store(false, Ordering::SeqCst);
    let (server, problem) = (host.other_sshd("0"), "the port must be 1 to 65535".to_owned());
    assert_eq!(host.desk.problem(&server), Some(problem.clone()));
    assert_eq!(host.desk.unanswered(&server), None);
    assert_eq!(host.desk.endpoints(&server), Err(problem.clone()));
    let refused = host.desk.invite(&server, &endpoint("mac.local", 22), NOW);
    assert_eq!(refused, Invitation::Refused(problem));
}

#[test]
fn a_code_waits_until_a_phone_uses_it() {
    let host = Host::new();
    let invite = host.issue();
    assert_eq!(host.desk.follow(&invite, NOW), Outcome::Waiting);
    host.redeem(&invite);
    assert_eq!(host.desk.follow(&invite, NOW + 1), Outcome::Added("Pocket".to_owned()));
    let phones = host.desk.phones().unwrap();
    assert_eq!(phones.len(), 1);
    assert_eq!((phones[0].id, phones[0].name.as_str()), (invite.id, "Pocket"));
}

#[test]
fn a_code_ends_at_its_deadline_and_a_phone_that_was_first_still_shows() {
    let host = Host::new();
    let (unused, used) = (host.issue(), host.issue());
    host.redeem(&used);
    assert_eq!(host.desk.follow(&unused, NOW + LIFETIME), Outcome::Expired);
    assert_eq!(host.invite_rows(), 0);
    assert_eq!(
        host.desk.follow(&used, NOW + LIFETIME),
        Outcome::Added("Pocket".to_owned())
    );
}

#[test]
fn a_cancelled_code_is_closed() {
    let host = Host::new();
    let invite = host.issue();
    assert_eq!(host.invite_rows(), 1);
    assert_eq!(host.desk.cancel(&invite), Ok(()));
    assert_eq!(host.invite_rows(), 0);
    assert_eq!(host.desk.follow(&invite, NOW), Outcome::Closed);
}

#[test]
fn a_code_whose_removal_failed_is_removed_at_the_quit() {
    let host = Host::new();
    let invite = host.issue();
    let (file, aside) = (host.keys_file(), host.root.path().join("aside"));
    std::fs::rename(&file, &aside).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert_eq!(host.desk.unremoved(NOW), None);
    let failure = host.desk.cancel(&invite).unwrap_err();
    // a later desk of the app tells of it too, until sshd refuses the code by itself
    assert_eq!(host.desk.clone().unremoved(NOW), Some(failure.clone()));
    assert_eq!(host.desk.unremoved(invite.expires), None);
    assert!(
        failure.starts_with("a pairing code could not be removed (") && failure.contains("so it stays valid until "),
        "{failure}"
    );
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(&aside, &file).unwrap();
    assert_eq!(host.invite_rows(), 1);

    host.desk.clone().close();
    assert_eq!(host.invite_rows(), 0);
    assert_eq!(host.desk.unremoved(NOW), None);
}

#[test]
fn no_code_outlives_the_quit() {
    let host = Host::new();
    host.desk.close();
    let late = host
        .desk
        .invite(&PairingSshd::default(), &endpoint("mac.local", 22), NOW);
    assert!(matches!(late, Invitation::Refused(_)), "{late:?}");
    assert_eq!(host.invite_rows(), 0);
}

#[test]
fn a_build_without_ngtermctl_gives_no_code() {
    let host = Host::new();
    let absent = host.root.path().join("absent");
    for bundled in [None, Some(absent.as_path())] {
        let desk = PhoneDesk::bundling(host.desk.system.clone(), bundled);
        let refused = desk.invite(&PairingSshd::default(), &endpoint("mac.local", 22), NOW);
        assert_eq!(
            refused,
            Invitation::Refused("ngtermctl is not bundled in this build".to_owned())
        );
    }
    let bundled = host.root.path().join("ngtermctl");
    std::fs::write(&bundled, "").unwrap();
    assert!(
        PhoneDesk::bundling(host.desk.system.clone(), Some(&bundled))
            .redeemer
            .is_ok()
    );
}

#[test]
fn a_removed_phone_warns_when_its_key_stays_on_another_line() {
    let host = Host::new();
    let pair = || {
        let invite = host.issue();
        host.redeem(&invite);
        host.desk.store.list().unwrap().remove(0)
    };
    assert_eq!(host.desk.remove(&pair()), Ok(None));

    let phone = pair();
    let text = std::fs::read_to_string(host.keys_file()).unwrap();
    std::fs::write(host.keys_file(), format!("{text}{PHONE_KEY} by-hand\n")).unwrap();
    let warning = host.desk.remove(&phone).unwrap().unwrap();
    assert!(warning.starts_with("Pocket's key is still in "), "{warning}");
    assert!(host.desk.store.list().unwrap().is_empty());
}
