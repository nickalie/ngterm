use std::sync::{Mutex, mpsc};
use std::thread;

use super::*;
use crate::paths::MapEnv;

const ED25519: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El";
const P256: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBB0YWn5nI3/jcOIN+av2gXa399urzWd1fBZRbanwNs2n2UVPMidCTr3W5gIQZZTSQXcqNM7FLTukswiL2udTvGI=";
const OTHER: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIN3E0V3cyG8bXmMEn8VhBoQPkGg8LLbsCxH7mLpg8Z4h";
const RSA: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQAB";
/// What `ssh-keygen -l` prints for the two keys.
const ED25519_PRINT: &str = "SHA256:dTEKDfmJZpthrLChtXnKhYI+2SfZtOdsqHwooHJMoTk";
const P256_PRINT: &str = "SHA256:v94tXtStsbw2dnShQc8XCBdfVUmaDNoJd/P2njZQCSM";

fn printed(stdout: impl Into<String>) -> Option<RemoteCommandResult> {
    RemoteCommandResult {
        status: 0,
        stdout: stdout.into(),
        stderr: String::new(),
    }
    .into()
}

fn refused(stderr: &str) -> Option<RemoteCommandResult> {
    RemoteCommandResult {
        status: 255,
        stdout: String::new(),
        stderr: stderr.to_owned(),
    }
    .into()
}

/// A host with three key files whose probes answer from the fields; it keeps what was asked.
struct Host {
    keys: tempfile::TempDir,
    global: Option<RemoteCommandResult>,
    matched: Option<RemoteCommandResult>,
    scanned: Vec<&'static str>,
    tailscale: Option<&'static str>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl Host {
    fn new() -> Self {
        let keys = tempfile::tempdir().unwrap();
        for (name, key) in [("ed25519", ED25519), ("ecdsa", P256), ("rsa", RSA)] {
            let file = keys.path().join(format!("ssh_host_{name}_key.pub"));
            std::fs::write(file, format!("{key} root@host\n")).unwrap();
        }
        Self {
            keys,
            global: None,
            matched: None,
            scanned: Vec::new(),
            tailscale: None,
            calls: Arc::default(),
        }
    }

    fn scanning(keys: &[&'static str]) -> Self {
        Self {
            scanned: keys.to_vec(),
            ..Self::new()
        }
    }

    fn identity(&self) -> HostIdentity {
        let (global, matched, calls) = (self.global.clone(), self.matched.clone(), Arc::clone(&self.calls));
        let scanned = self.scanned.clone();
        let tailscale = self.tailscale;
        HostIdentity::new("me", "/home/me", self.keys.path()).running(move |argv| {
            calls.lock().unwrap().push(argv.join(" "));
            match argv[0].as_str() {
                "ssh-keyscan" => {
                    let types: Vec<&str> = argv[4].split(',').collect();
                    let shown = scanned.iter().filter(|key| types.iter().any(|kind| key.contains(kind)));
                    let shown: Vec<String> = shown.map(|key| format!("host {key}\n")).collect();
                    printed(format!("# host:22 SSH-2.0\n{}", shown.concat()))
                }
                "tailscale" => printed(tailscale?),
                program if program.ends_with("sshd") => {
                    if argv.iter().any(|word| word == "-T") {
                        matched.clone()
                    } else {
                        global.clone()
                    }
                }
                _ => None,
            }
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    /// The fingerprints of the key files, in the order of their names.
    fn prints() -> Vec<String> {
        vec![P256_PRINT.to_owned(), ED25519_PRINT.to_owned()]
    }
}

fn code(host: &str, port: u16, fingerprints: Vec<String>) -> Pairing {
    Pairing::Code(PairingCode {
        host: host.to_owned(),
        port,
        user: "me".to_owned(),
        fingerprints,
        invite_seed: None,
        confirm: false,
    })
}

#[test]
fn the_config_comes_from_the_query_that_applies_this_users_rules() {
    let host = Host {
        matched: printed("port 2222\nauthorizedkeysfile .ssh/phones\n"),
        global: printed("port 22\n"),
        ..Host::new()
    };
    let config = host.identity().config(Some("100.64.1.2"), Some(2222)).unwrap();
    assert_eq!(config.ports, [2222]);
    assert_eq!(config.authorized_keys_files, [".ssh/phones"]);
    assert_eq!(
        host.calls(),
        ["sshd -G", "sshd -G -T -C user=me,lport=2222,laddr=100.64.1.2"]
    );
}

#[test]
fn the_query_names_sshds_own_port_and_no_local_name() {
    let host = Host {
        global: printed("Port 2200\nport 22\n"),
        ..Host::new()
    };
    assert_eq!(
        host.identity().config(Some("box.ts.net"), None).unwrap().ports,
        [2200, 22]
    );
    assert_eq!(host.calls()[1], "sshd -G -T -C user=me,lport=2200");
    assert_eq!(Host::new().identity().config(None, None), None);
    let no_port = Host {
        global: printed("hostkey /etc/ssh/k\n"),
        ..Host::new()
    };
    assert_eq!(no_port.identity().config(None, None), None);
}

#[test]
fn a_refused_query_gives_what_sshd_said_before_its_usage() {
    let host = Host {
        matched: refused("a: Deprecated option\n  b: Permission denied\nusage: sshd [-46]\n  more\n"),
        ..Host::new()
    };
    assert_eq!(
        host.identity().matched_config(None, Some(22)),
        Err(Some("a: Deprecated option; b: Permission denied".to_owned()))
    );
    assert_eq!(diagnostic("usage: sshd\n"), None);
}

#[cfg(unix)]
#[test]
fn a_shell_reads_the_query_for_the_administrator_as_sshds_own_arguments() {
    let identity = HostIdentity::new(r"CORP\jane", "/home/me", "/etc/ssh").serving(None, Some("/my ssh/it's"));
    let script = format!("printf '%s\\n' {}", identity.matched_query(Some("::1"), Some(22)));
    let output = std::process::Command::new("sh").args(["-c", &script]).output().unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "sshd\n-f\n/my ssh/it's\n-G\n-T\n-C\nuser=CORP\\jane,lport=22,laddr=::1\n"
    );
}

#[test]
fn a_refused_report_says_how_to_correct_it() {
    let said = "/r line 83: Invalid environment.";
    let refusal = |config, said| {
        let identity = HostIdentity::new("me", "/home/me", "/etc/ssh").serving(None, config);
        identity.unreported("h", Some(22), said)
    };
    let plain = "sshd did not report me's settings for port 22, which pairing needs to confirm the code's login can run \
                 only its own command";
    assert_eq!(refusal(None, None), plain);
    assert_eq!(refusal(None, Some(said)), format!("{plain}: {said}"));
    assert_eq!(
        refusal(Some("/r"), Some("unknown option -- G")),
        format!("{plain}: unknown option -- G")
    );
    assert_eq!(
        refusal(Some("/r"), Some(said)),
        format!(
            "{plain}: {said}; if /r is a report that sshd printed, a value with a space has no quotes there. Put double \
             quotes around the value in the line that sshd names, and run phone pair again"
        )
    );
}

#[test]
fn in_settings_a_refusal_names_the_fields_of_the_page() {
    let refusal = |config, port, said| {
        let identity = HostIdentity::new("me", "/home/me", "/etc/ssh").serving(None, config);
        identity.in_settings().unreported("h", port, Some(said))
    };
    let denied = refusal(None, None, "/etc/ssh/sshd_config: Permission denied");
    for part in [
        "run `sshd -G -T -C user=me` with administrator rights",
        "set the program and the port of sshd",
        "that file as its config",
    ] {
        assert!(denied.contains(part), "{denied}");
    }
    let damaged = refusal(Some("/r"), Some(22), "/r line 83: Invalid environment.");
    assert!(damaged.ends_with("and open Add Phone again"), "{damaged}");
    for text in [denied, damaged] {
        assert!(!text.contains("phone pair") && !text.contains("--"), "{text}");
    }
}

#[test]
fn a_keys_file_that_sshd_does_not_read_is_refused() {
    let identity = Host::new().identity();
    let file = identity.keys_file().to_owned();
    assert_eq!(file, Path::new("/home/me/.ssh/authorized_keys"));
    for (files, read) in [
        (".ssh/authorized_keys .ssh/authorized_keys2", true),
        ("%h/.ssh/authorized_keys", true),
        ("/home/%u/./.ssh/authorized_keys", true),
        ("/etc/ssh/keys/%u", false),
        ("none", false),
        (".ssh/phones", false),
        ("%h/.ssh/authorized_keys%%", false),
    ] {
        let config = parse_config(&format!("port 22\nauthorizedkeysfile {files}\n")).unwrap();
        let refusal = (!read).then(|| format!("sshd reads AuthorizedKeysFile {files} for me, not {}", file.display()));
        assert_eq!(identity.keys_file_refusal(&file, Some(&config)), refusal, "{files}");
    }
    assert_eq!(identity.keys_file_refusal(Path::new("/x"), None), None);
}

#[test]
fn windows_name_for_program_data_is_the_parent_of_sshds_directory() {
    let identity = HostIdentity::new("me", "/home/me", "/data/ssh");
    let config = parse_config("port 22\nauthorizedkeysfile __PROGRAMDATA__/ssh/administrators_authorized_keys\n");
    let file = Path::new("/data/ssh").join(ADMINISTRATORS_KEYS);
    assert_eq!(identity.keys_file_refusal(&file, config.as_ref()), None);
}

#[test]
fn a_config_reads_each_setting_pairing_needs() {
    let config = parse_config(
        "port 22\nlistenaddress [fd00::5]:22\nlistenaddress 192.168.1.33:22\nhostkey /etc/my ssh/k\n\
         forcecommand /usr/libexec/sftp-server -l INFO\npermittunnel no\nusedns\n",
    )
    .unwrap();
    assert_eq!(config.listen_addresses, ["fd00::5", "192.168.1.33"]);
    assert_eq!(config.host_keys, ["/etc/my ssh/k"]);
    assert_eq!(
        config.force_command.as_deref(),
        Some("/usr/libexec/sftp-server -l INFO")
    );
    assert!(!config.permit_tunnel);
    for tunnel in ["", "permittunnel yes\n", "permittunnel point-to-point\n"] {
        let config = parse_config(&format!("port 22\nforcecommand none\n{tunnel}")).unwrap();
        assert!(config.permit_tunnel && config.force_command.is_none(), "{tunnel}");
    }
}

#[test]
fn a_code_names_only_the_host_keys_the_listener_showed() {
    let host = Host::scanning(&[ED25519, OTHER]);
    assert_eq!(
        host.identity().pairing("100.64.1.2", 2222, None),
        code("100.64.1.2", 2222, vec![ED25519_PRINT.to_owned()])
    );
    assert_eq!(host.calls(), ["ssh-keyscan -T 3 -t ed25519,ecdsa -p 2222 100.64.1.2"]);

    let host = Host::scanning(&[ED25519, P256]);
    assert_eq!(
        host.identity().pairing("box.local", 22, None),
        code("box.local", 22, Host::prints())
    );
}

#[test]
fn no_listener_and_a_foreign_one_give_the_fingerprints_to_check_by_hand() {
    let address = || "box.local".to_owned();
    let silent = Host::new();
    let no_listener = Unconfirmed::NoListener {
        address: address(),
        port: 22,
    };
    assert_eq!(
        silent.identity().pairing("box.local", 22, None),
        Pairing::Unconfirmed(no_listener, Host::prints())
    );
    for key in [OTHER, RSA] {
        let host = Host::scanning(&[key]);
        let no_key = Unconfirmed::NoUsableKey {
            address: address(),
            port: 22,
        };
        assert_eq!(
            host.identity().pairing("box.local", 22, None),
            Pairing::Unconfirmed(no_key, Host::prints()),
            "{key}"
        );
    }
}

#[test]
fn a_listener_with_an_rsa_key_alone_answers() {
    assert!(Host::scanning(&[RSA]).identity().answers("127.0.0.1", 22));
    assert!(!Host::new().identity().answers("127.0.0.1", 22));
}

#[test]
fn a_code_relies_on_a_fresh_scan_and_a_check_asks_the_listener_again() {
    let host = Host::scanning(&[ED25519]);
    let identity = host.identity();
    let scans = || host.calls().len();
    let coded = |port| matches!(identity.pairing("box.local", port, None), Pairing::Code(_));
    assert!(identity.answers("box.local", 22) && coded(22) && coded(22));
    assert_eq!(scans(), 1);
    assert!(coded(2222));
    assert_eq!(scans(), 2, "another port is another listener");
    assert!(identity.answers("box.local", 22));
    assert_eq!(scans(), 3);

    for last in identity.scans.lock().unwrap().values() {
        let mut last = last.lock().unwrap();
        let ended = &mut last.as_mut().unwrap().ended;
        *ended = ended.checked_sub(FRESH).unwrap();
    }
    assert!(coded(22));
    assert_eq!(scans(), 4, "an old scan is not enough");
}

#[test]
fn a_check_that_finds_no_ssh_server_ends_the_kept_scans_of_its_port_alone() {
    let (host, stopped) = (Host::scanning(&[ED25519]), Host::new());
    let identity = host.identity();
    let coded = |port| matches!(identity.pairing("box.local", port, None), Pairing::Code(_));
    assert!(coded(22) && coded(2222));
    let check = HostIdentity {
        scans: Arc::clone(&identity.scans),
        ..stopped.identity()
    };
    assert!(!check.answers("127.0.0.1", 22));
    assert!(coded(2222));
    assert_eq!(host.calls().len(), 2, "the scan of the other port stays");
    assert!(coded(22));
    assert_eq!(host.calls().len(), 3, "the scan of the checked port is gone");
}

#[test]
fn a_code_after_a_refusal_asks_the_listener_again() {
    for shown in [&[][..], &[OTHER], &[RSA]] {
        let (wrong, right) = (Host::scanning(shown), Host::scanning(&[ED25519]));
        let before = wrong.identity();
        let refused = before.pairing("box.local", 22, None);
        assert!(matches!(refused, Pairing::Unconfirmed(..)), "{refused:?}");
        let after = HostIdentity {
            scans: Arc::clone(&before.scans),
            ..right.identity()
        };
        assert_eq!(
            after.pairing("box.local", 22, None),
            code("box.local", 22, vec![ED25519_PRINT.to_owned()]),
            "{shown:?}"
        );
    }
}

#[test]
fn codes_that_wait_for_a_silent_address_share_its_scan() {
    const CODES: usize = 3;
    let host = Host::new();
    let (silent, identity) = (host.identity(), host.identity());
    let scans = Arc::clone(&identity.scans);
    let identity = identity.running(move |argv| {
        let last = Arc::clone(&scans.lock().unwrap()[&("box.local".to_owned(), 22)]);
        let started = Instant::now();
        // the map, this probe and each code hold it
        while Arc::strong_count(&last) < CODES + 2 && started.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(1));
        }
        (silent.run)(argv)
    });
    let refused = || matches!(identity.pairing("box.local", 22, None), Pairing::Unconfirmed(..));
    thread::scope(|scope| {
        for code in [(); CODES].map(|()| scope.spawn(refused)) {
            assert!(code.join().unwrap());
        }
    });
    assert_eq!(
        host.calls(),
        [
            "ssh-keyscan -T 3 -t ed25519,ecdsa -p 22 box.local",
            "ssh-keyscan -T 3 -t rsa -p 22 box.local"
        ]
    );
}

#[test]
fn a_code_does_not_wait_for_the_scan_of_another_address() {
    let host = Host::scanning(&[ED25519]);
    let answering = host.identity();
    let (slow, slow_started) = mpsc::channel();
    let (quick, quick_started) = mpsc::channel();
    let quick_started = Mutex::new(quick_started);
    let limit = Duration::from_secs(5);
    let identity = host.identity().running(move |argv| {
        if argv.last()? == "slow.local" {
            slow.send(()).ok()?;
            quick_started.lock().unwrap().recv_timeout(limit).ok()?;
        } else {
            quick.send(()).ok()?;
        }
        (answering.run)(argv)
    });
    let coded = |address| matches!(identity.pairing(address, 22, None), Pairing::Code(_));
    thread::scope(|scope| {
        let waiting = scope.spawn(|| coded("slow.local"));
        slow_started.recv_timeout(limit).unwrap();
        assert!(coded("quick.local"));
        assert!(waiting.join().unwrap(), "the other address had to wait");
    });
}

#[test]
fn an_address_that_is_not_one_host_is_never_scanned() {
    for address in ["-oProxyCommand=touch /tmp/x", "a,b", "10.0.0.0/8", "my box"] {
        let host = Host::scanning(&[ED25519]);
        assert!(!host.identity().answers(address, 22));
        assert_eq!(host.calls(), [""; 0], "{address}");
    }
}

#[test]
fn the_host_keys_that_sshd_names_replace_those_of_its_directory() {
    let host = Host::scanning(&[P256]);
    let named = |file: &str| parse_config(&format!("port 22\nhostkey {file}\n"));
    let configured = named(host.keys.path().join("ssh_host_ed25519_key").to_str().unwrap());
    let no_key = Unconfirmed::NoUsableKey {
        address: "h".to_owned(),
        port: 22,
    };
    assert_eq!(
        host.identity().pairing("h", 22, configured.as_ref()),
        Pairing::Unconfirmed(no_key, vec![ED25519_PRINT.to_owned()])
    );
    assert_eq!(
        host.identity().pairing("h", 22, named("/nonexistent/key").as_ref()),
        Pairing::Unconfirmed(Unconfirmed::NoKeyFiles, Vec::new())
    );
}

#[test]
fn a_phone_dials_the_tailscale_name_first_and_never_loopback() {
    let host = Host {
        tailscale: Some(r#"{"Self":{"DNSName":"box.ts.net."}}"#),
        ..Host::new()
    };
    assert_eq!(host.identity().addresses()[0], "box.ts.net");
    for tailscale in [None, Some("{"), Some(r#"{"Self":{"DNSName":""}}"#)] {
        let host = Host {
            tailscale,
            ..Host::new()
        };
        let addresses = host.identity().addresses();
        assert_eq!(addresses.first().cloned(), host_name());
        assert!(!addresses.contains(&"127.0.0.1".to_owned()), "{addresses:?}");
    }
}

#[test]
fn a_named_sshd_answers_each_query_from_its_config() {
    let host = Host {
        global: printed("port 2222\n"),
        ..Host::new()
    };
    let identity = host.identity().serving(Some("/opt/sshd"), Some("/opt/sshd_config"));
    assert_eq!(identity.config(None, None).unwrap().ports, [2222]);
    assert_eq!(
        host.calls(),
        [
            "/opt/sshd -f /opt/sshd_config -G",
            "/opt/sshd -f /opt/sshd_config -G -T -C user=me,lport=2222"
        ]
    );
}

#[test]
fn a_fixture_stands_in_for_the_home_and_for_sshds_directory() {
    let directory = tempfile::tempdir().unwrap();
    let env = MapEnv::new()
        .with_passwd_home("/home/me")
        .with(FIXTURE, directory.path());
    let offered = |config: &'static str| {
        HostIdentity::current(&env)
            .running(move |argv| {
                assert!(argv[2].ends_with("sshd_config"), "{argv:?}");
                printed(config)
            })
            .addresses()
    };
    assert_eq!(
        HostIdentity::current(&env).keys_file(),
        directory.path().join(".ssh").join("authorized_keys")
    );
    assert_eq!(offered("port 2422\n"), ["127.0.0.1"]);
    assert_eq!(
        offered("port 2422\nlistenaddress 0.0.0.0:2422\nlistenaddress [::]:2422\n"),
        ["127.0.0.1"]
    );
    assert_eq!(
        offered(
            "port 2422\nlistenaddress 192.168.1.33:2422\nlistenaddress [fd00::5]:2422\nlistenaddress 192.168.1.33:1\n"
        ),
        ["192.168.1.33", "fd00::5"]
    );
}

#[test]
fn a_relative_fixture_is_under_the_working_directory() {
    let env = MapEnv::new().with_passwd_home("/home/me").with(FIXTURE, "not/absolute");
    let fixture = std::env::current_dir().unwrap().join("not").join("absolute");
    assert_eq!(
        HostIdentity::current(&env).keys_file(),
        fixture.join(".ssh").join("authorized_keys")
    );
}

#[test]
fn the_current_user_has_the_keys_file_that_sshd_reads() {
    let env = MapEnv::new()
        .with("USERNAME", "me")
        .with_passwd_home(std::env::temp_dir())
        .with(FIXTURE, "");
    let identity = HostIdentity::current(&env);
    assert!(!identity.user().is_empty());
    let name = identity.keys_file().file_name().unwrap();
    assert!(name == "authorized_keys" || cfg!(windows) && name == ADMINISTRATORS_KEYS);
    assert!(identity.keys_file().is_absolute());
    assert!(format!("{identity:?}").contains("keys_file"));
}

#[test]
fn a_probe_that_is_not_installed_gives_nothing() {
    let argv = |words: &[&str]| words.iter().map(|&word| word.to_owned()).collect::<Vec<_>>();
    assert_eq!(run_bounded(&argv(&["ngterm-no-such-program"])), None);
    assert_eq!(run_bounded(&argv(&["/nonexistent/sshd", "-G"])), None);
    let program = std::env::current_exe().unwrap();
    let listed = run_bounded(&argv(&[program.to_str().unwrap(), "--help"])).unwrap();
    assert_eq!(listed.status, 0);
}
