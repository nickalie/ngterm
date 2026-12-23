//! Upstream's `RemotesTests.swift`, and the check over a fake ssh and sshd.

use super::super::tree::RemoteCommandResult;
use super::*;

fn target_at(host: &str, port: u16, addresses: &[&str]) -> Target {
    Target {
        host: host.to_owned(),
        port,
        addresses: addresses.iter().map(|address| address.parse().unwrap()).collect(),
    }
}

fn owned(address: IpAddr) -> bool {
    ["192.168.1.36", "fd00::36"]
        .iter()
        .any(|own| own.parse::<IpAddr>().unwrap() == address)
}

/// Upstream's `selfIsThisMacsOwnSshd`.
#[test]
fn self_is_this_machines_own_sshd() {
    let identity = Identity {
        names: ["umbp", "UMBP", "UMBP.local"].map(str::to_owned).to_vec(),
        has_sshd: true,
        ports: vec![22],
    };
    for (name, target, expected) in [
        ("an address", target_at("192.168.1.36", 22, &["192.168.1.36"]), true),
        ("an address not resolved", target_at("192.168.1.36", 22, &[]), true),
        ("an alias", target_at("studio.lan", 22, &["fd00::36"]), true),
        (
            "a mapped address",
            target_at("studio.lan", 22, &["::ffff:192.168.1.36"]),
            true,
        ),
        ("its Bonjour name", target_at("umbp.local", 22, &[]), true),
        ("its name with the root dot", target_at("umbp.local.", 22, &[]), true),
        ("loopback", target_at("127.0.0.1", 22, &["127.0.0.1"]), true),
        ("the name of loopback", target_at("localhost", 22, &[]), true),
        ("a name on 127.0.1.1", target_at("umbp.lan", 22, &["127.0.1.1"]), true),
        (
            "a forwarded loopback port",
            target_at("127.0.0.1", 2222, &["127.0.0.1"]),
            false,
        ),
        ("its name on another port", target_at("umbp", 2222, &[]), false),
        (
            "another machine",
            target_at("192.168.1.33", 22, &["192.168.1.33"]),
            false,
        ),
    ] {
        assert_eq!(is_self(&target, &identity, owned), expected, "{name}");
    }
}

/// Only a container, a VM or WSL can answer on loopback there.
#[test]
fn without_an_sshd_loopback_is_no_part_of_this_machine() {
    let identity = Identity {
        names: ["umbp", "localhost"].map(str::to_owned).to_vec(),
        has_sshd: false,
        ports: vec![22],
    };
    for (name, target, expected) in [
        (
            "the name of loopback",
            target_at("localhost", 22, &["127.0.0.1"]),
            false,
        ),
        ("loopback", target_at("127.0.0.1", 22, &["127.0.0.1"]), false),
        ("IPv6 loopback", target_at("::1", 22, &["::1"]), false),
        ("an alias of loopback", target_at("wsl", 22, &["127.0.0.1"]), false),
        ("its name", target_at("umbp", 22, &["127.0.1.1"]), true),
        ("its address", target_at("studio.lan", 22, &["192.168.1.36"]), true),
    ] {
        assert_eq!(is_self(&target, &identity, owned), expected, "{name}");
    }
}

/// Answers `ssh -G HOST` by its host and every `sshd -G` with one config.
struct Configs {
    sshd: RemoteCommandResult,
}

fn printed(status: i32, stdout: &str) -> RemoteCommandResult {
    RemoteCommandResult {
        status,
        stdout: stdout.to_owned(),
        stderr: String::new(),
    }
}

impl RemoteCommandRunner for Configs {
    fn run(&self, argv: &[String], _deadline: Duration) -> RemoteCommandResult {
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["ssh", "-G", host] => match *host {
                "alias" => printed(0, "host alias\nhostname studio.lan\nport 2200\nproxyusefdpass no\n"),
                "gate" => printed(0, "hostname 127.0.0.1\nport 2222\n"),
                "inner" => printed(0, "hostname localhost\nport 2200\nproxyjump bastion\n"),
                "tunnel" => printed(0, "hostname localhost\nport 2200\nproxycommand nc %h %p\n"),
                "direct" => printed(0, "hostname localhost\nport 2200\nproxycommand none\n"),
                "stalled" => {
                    std::thread::sleep(Duration::from_secs(5));
                    printed(0, "hostname localhost\nport 2200\n")
                }
                "broken" => printed(255, "hostname localhost\nport 2200\n"),
                host => printed(0, &format!("hostname {host}\nport 22\n")),
            },
            [_, "-G"] => self.sshd.clone(),
            _ => printed(1, ""),
        }
    }
}

fn check(sshd: RemoteCommandResult, deadline: Duration, destinations: &[&str]) -> Vec<String> {
    check_with(Some("/usr/sbin/sshd"), sshd, deadline, destinations)
}

fn check_with(
    installed: Option<&str>,
    sshd: RemoteCommandResult,
    deadline: Duration,
    destinations: &[&str],
) -> Vec<String> {
    let probes = Arc::new(Probes {
        runner: Arc::new(Configs { sshd }),
        hostname: Some("umbp".to_owned()),
        sshd: installed.map(str::to_owned),
        resolve: |host| match host {
            "studio.lan" => vec!["fd00::36".parse().unwrap()],
            _ => Vec::new(),
        },
        owns: owned,
        deadline,
    });
    let destinations: Vec<String> = destinations.iter().map(|&word| word.to_owned()).collect();
    let mut found: Vec<String> = self_destinations(&destinations, &probes).into_iter().collect();
    found.sort();
    found
}

#[test]
fn a_destination_is_judged_by_what_ssh_connects_to() {
    let sshd = printed(0, "Port 2200\nPort 22\nListenAddress [::]:22\n");
    let destinations = [
        "alias",
        "ngterm:direct",
        "gate",
        "inner",
        "tunnel",
        "broken",
        "umbp",
        "mini",
        "agterm:umbp",
        "-G",
    ];
    assert_eq!(
        check(sshd, Duration::from_secs(30), &destinations),
        ["alias", "ngterm:direct", "umbp"]
    );
}

#[test]
fn an_sshd_that_tells_no_port_is_taken_to_listen_on_22() {
    assert_eq!(
        check(printed(1, "Port 2200\n"), Duration::from_secs(30), &["umbp", "direct"]),
        ["umbp"]
    );
}

#[test]
fn a_machine_with_no_sshd_leaves_loopback_a_remote() {
    let found = check_with(
        None,
        printed(1, ""),
        Duration::from_secs(30),
        &["localhost", "127.0.0.1", "umbp"],
    );
    assert_eq!(found, ["umbp"]);
}

#[test]
fn a_destination_that_stalls_holds_back_no_other() {
    let started = Instant::now();
    let found = check(printed(1, ""), Duration::from_millis(1500), &["stalled", "umbp"]);
    assert_eq!(found, ["umbp"]);
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}

#[test]
fn the_system_tells_its_own_addresses_from_others() {
    assert!(owns_address("127.0.0.1".parse().unwrap()));
    assert!(!owns_address("192.0.2.7".parse().unwrap()));
    assert!(!owns_address("2001:db8::7".parse().unwrap()));
    // what a kernel that binds to any address is asked instead
    assert!(is_own_source("127.0.0.1".parse().unwrap()));
    assert!(!is_own_source("192.0.2.7".parse().unwrap()));
    assert!(!is_own_source("2001:db8::7".parse().unwrap()));
    assert!(resolve("127.0.0.1").contains(&"127.0.0.1".parse().unwrap()));
    assert!(resolve("no\0host").is_empty());
}

/// The real `ssh -G`, where this machine has ssh; loopback is this machine only where it has an sshd too.
#[test]
fn loopback_is_this_machine_and_a_forwarded_port_is_not() {
    let probes = Probes {
        runner: Arc::new(ProcessRemoteRunner),
        hostname: None,
        sshd: system_sshd(),
        resolve,
        owns: owns_address,
        deadline: CHECK_DEADLINE,
    };
    if output(&probes, &["ssh", "-G", "127.0.0.1"]).is_none() {
        eprintln!("skipped: no ssh here");
        return;
    }
    let port = identity(&probes).ports[0];
    let own = format!("ssh://127.0.0.1:{port}");
    let destinations = [own.clone(), "ssh://127.0.0.1:1".to_owned()];
    let expected = probes.sshd.iter().map(|_| own.clone()).collect();
    assert_eq!(self_check(None)(&destinations), expected);
}
