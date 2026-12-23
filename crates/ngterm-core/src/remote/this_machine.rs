//! Which `remotes.conf` entries are this machine (upstream's `RemoteSelf`), so the pickers leave them out and
//! `remote.list` marks them. An entry is this machine when ssh, by the user's own config, would reach this machine's own
//! sshd: a port that sshd listens on, and a host that is loopback, one of this machine's names or one of its addresses.
//! A loopback port forwarded to a container or VM stays a remote. Where `sshd_paths` holds no sshd, so does every
//! loopback host: a container, a VM or WSL can answer there. Another ssh server (dropbear) counts as none.
//!
//! Beyond upstream, two kinds of entry stay remotes: one that ssh reaches through a proxy, since the proxy resolves its
//! host name there (`localhost` behind a jump host is the far machine), and one pinned to agterm (`agterm:HOST`), since
//! it names another app's sessions, which ngterm on the same machine can attach.
//!
//! An address is this machine's when a socket binds to it, which every OS answers without a list of its interfaces.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs as _, UdpSocket};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ngterm_proto::RemotePeer;
use socket2::{Domain, Protocol, Socket, Type};

use super::peer;
use super::tree::{ProcessRemoteRunner, RemoteCommandRunner, is_host};
use crate::link_policy::normalized_host;

/// Gives the destinations that are this machine. It blocks, so it runs on a thread of its own.
pub type SelfCheck = Arc<dyn Fn(&[String]) -> HashSet<String> + Send + Sync>;

/// How long one check may take; a destination not resolved by then counts as a remote.
const CHECK_DEADLINE: Duration = Duration::from_secs(5);
/// How long `ssh -G`, `sshd -G` and `scutil` may each take.
const COMMAND_DEADLINE: Duration = Duration::from_secs(4);
/// How long a name may take to resolve; the system's resolver has no limit of its own.
const RESOLVE_DEADLINE: Duration = Duration::from_secs(2);
const SSH_PORT: u16 = 22;

/// Where the system's sshd can be: one started by name refuses to run, and one of the user's own reads another config.
#[cfg(not(windows))]
fn sshd_paths() -> Vec<String> {
    [
        "/usr/sbin/sshd",
        "/usr/bin/sshd",
        "/run/current-system/sw/bin/sshd",
        "/usr/local/sbin/sshd",
    ]
    .map(str::to_owned)
    .to_vec()
}

#[cfg(windows)]
fn sshd_paths() -> Vec<String> {
    windows_sshd_paths(|name| std::env::var(name).ok())
}

/// The sshd that Windows ships, then the one that the Win32-OpenSSH installer puts in place.
#[cfg(any(windows, test))]
fn windows_sshd_paths(variable: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let folder = |name, default: &str| {
        variable(name)
            .filter(|folder| !folder.is_empty())
            .unwrap_or_else(|| default.to_owned())
    };
    vec![
        format!(r"{}\System32\OpenSSH\sshd.exe", folder("SystemRoot", r"C:\Windows")),
        format!(r"{}\OpenSSH\sshd.exe", folder("ProgramFiles", r"C:\Program Files")),
    ]
}

/// What names this machine: its host names, whether an sshd was found, and the ports that one listens on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    names: Vec<String>,
    has_sshd: bool,
    ports: Vec<u16>,
}

/// A destination as ssh connects to it, with the addresses its host resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    host: String,
    port: u16,
    addresses: Vec<IpAddr>,
}

/// Whether `target` reaches this machine's own sshd; `owns` tells whether an address is this machine's.
fn is_self(target: &Target, identity: &Identity, owns: impl Fn(IpAddr) -> bool) -> bool {
    if !identity.ports.contains(&target.port) {
        return false;
    }
    let host = normalized_host(&target.host);
    if host == "localhost" {
        return identity.has_sshd;
    }
    if identity.names.iter().any(|name| normalized_host(name) == host) {
        return true;
    }
    host.parse()
        .into_iter()
        .chain(target.addresses.iter().copied())
        .map(|address: IpAddr| address.to_canonical())
        .any(|address| {
            if address.is_loopback() {
                identity.has_sshd
            } else {
                owns(address)
            }
        })
}

/// What the check asks the system.
struct Probes {
    runner: Arc<dyn RemoteCommandRunner>,
    /// This machine's host name.
    hostname: Option<String>,
    /// Where to look for the system's sshd, at each check, as one can come or go while the app runs.
    sshd_paths: Vec<String>,
    resolve: fn(&str) -> Vec<IpAddr>,
    owns: fn(IpAddr) -> bool,
    deadline: Duration,
}

/// The check of this machine, whose host name is `hostname`.
#[must_use]
pub fn self_check(hostname: Option<String>) -> SelfCheck {
    let probes = Arc::new(Probes {
        runner: Arc::new(ProcessRemoteRunner),
        hostname,
        sshd_paths: sshd_paths(),
        resolve,
        owns: owns_address,
        deadline: CHECK_DEADLINE,
    });
    Arc::new(move |destinations| self_destinations(destinations, &probes))
}

enum Found {
    Identity(Identity),
    Target(String, Target),
}

type Work = Box<dyn FnOnce(&Probes) -> Option<Found> + Send>;

/// The subset of `destinations` that is this machine, each asked on a thread of its own.
fn self_destinations(destinations: &[String], probes: &Arc<Probes>) -> HashSet<String> {
    let deadline = Instant::now() + probes.deadline;
    let (sender, found) = mpsc::channel();
    let ask = |work: Work| {
        let (sender, probes) = (sender.clone(), Arc::clone(probes));
        let started = std::thread::Builder::new()
            .name("ngterm.self-check".to_owned())
            .spawn(move || {
                if let Some(found) = work(&probes) {
                    let _ = sender.send(found);
                }
            });
        if let Err(error) = started {
            tracing::warn!(%error, "remotes.conf: a check for this machine did not start");
        }
    };
    ask(Box::new(|probes| Some(Found::Identity(identity(probes)))));
    for destination in destinations {
        let destination = destination.clone();
        ask(Box::new(move |probes| {
            target(&destination, probes).map(|target| Found::Target(destination, target))
        }));
    }
    drop(sender);
    let mut identity = None;
    let mut targets = Vec::new();
    while let Ok(answer) = found.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        match answer {
            Found::Identity(answer) => identity = Some(answer),
            Found::Target(destination, target) => targets.push((destination, target)),
        }
    }
    let Some(identity) = identity else {
        return HashSet::new();
    };
    targets
        .into_iter()
        .filter(|(_, target)| is_self(target, &identity, probes.owns))
        .map(|(destination, _)| destination)
        .collect()
}

/// The stdout of `argv` when it exits 0.
fn output(probes: &Probes, argv: &[&str]) -> Option<String> {
    let argv: Vec<String> = argv.iter().map(|&word| word.to_owned()).collect();
    let result = probes.runner.run(&argv, COMMAND_DEADLINE);
    (result.status == 0).then_some(result.stdout)
}

fn identity(probes: &Probes) -> Identity {
    let mut names: Vec<String> = probes.hostname.iter().cloned().collect();
    // the Bonjour name follows a conflict on the network, so it can differ from the host name
    if cfg!(target_os = "macos")
        && let Some(local) = output(probes, &["scutil", "--get", "LocalHostName"])
    {
        let local = local.trim();
        names.extend([local.to_owned(), format!("{local}.local")]);
    }
    names.retain(|name| !name.is_empty());
    let sshd = probes
        .sshd_paths
        .iter()
        .find(|path| std::path::Path::new(path).exists());
    let mut ports: Vec<u16> = sshd
        .and_then(|sshd| output(probes, &[sshd, "-G"]))
        .map(|config| values(&config, "port").filter_map(|port| port.parse().ok()).collect())
        .unwrap_or_default();
    if ports.is_empty() {
        ports.push(SSH_PORT);
    }
    Identity {
        names,
        has_sshd: sshd.is_some(),
        ports,
    }
}

/// Where ssh connects for `destination` by the user's config, so an alias is judged by its real host; `None` for a
/// destination that is never this machine.
fn target(destination: &str, probes: &Probes) -> Option<Target> {
    let (pin, host) = peer::destination(destination);
    if pin == Some(RemotePeer::Agterm) || !is_host(host) {
        return None;
    }
    let config = output(probes, &["ssh", "-G", host])?;
    let proxied = ["proxyjump", "proxycommand"]
        .into_iter()
        .flat_map(|key| values(&config, key))
        .any(|value| value != "none");
    if proxied {
        return None;
    }
    let host = values(&config, "hostname").next()?.to_owned();
    let port = values(&config, "port").next()?.parse().ok()?;
    let addresses = resolved(&host, probes.resolve);
    Some(Target { host, port, addresses })
}

/// The values of `key` in a config that `ssh -G` or `sshd -G` printed; ssh prints its keys in lower case, a new sshd
/// does not.
fn values<'a>(config: &'a str, key: &'a str) -> impl Iterator<Item = &'a str> {
    config
        .lines()
        .filter_map(|line| line.trim().split_once(' '))
        .filter(move |(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.trim())
}

/// `host`'s addresses, or none when the resolver stalls; its thread is then left behind.
fn resolved(host: &str, resolve: fn(&str) -> Vec<IpAddr>) -> Vec<IpAddr> {
    let (sender, addresses) = mpsc::channel();
    let host = host.to_owned();
    let started = std::thread::Builder::new()
        .name("ngterm.self-resolve".to_owned())
        .spawn(move || sender.send(resolve(&host)));
    if started.is_err() {
        return Vec::new();
    }
    addresses.recv_timeout(RESOLVE_DEADLINE).unwrap_or_default()
}

fn resolve(host: &str) -> Vec<IpAddr> {
    (host, SSH_PORT)
        .to_socket_addrs()
        .map(|addresses| addresses.map(|address| address.ip()).collect())
        .unwrap_or_default()
}

/// Whether `address` is one of this machine's.
fn owns_address(address: IpAddr) -> bool {
    // a kernel set to bind to any address (`ip_nonlocal_bind`) also takes one that documentation reserves
    let nobodys = match address {
        IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
        IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
    };
    if binds(nobodys) {
        return is_own_source(address);
    }
    binds(address)
}

/// Whether the kernel reaches `address` from `address` itself, as it does only for an address of its own. It misses a
/// second address in one subnet, which then stays a remote. A UDP connect sends nothing.
fn is_own_source(address: IpAddr) -> bool {
    let any = match address {
        IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    };
    UdpSocket::bind((any, 0))
        .and_then(|socket| {
            socket.connect((address, SSH_PORT))?;
            socket.local_addr()
        })
        .is_ok_and(|source| source.ip() == address)
}

/// Whether a socket binds to `address`. It never listens, so no firewall asks about it.
fn binds(address: IpAddr) -> bool {
    let address = SocketAddr::new(address, 0);
    Socket::new(Domain::for_address(address), Type::STREAM, Some(Protocol::TCP))
        .and_then(|socket| socket.bind(&address.into()))
        .is_ok()
}

#[cfg(test)]
#[path = "this_machine_tests.rs"]
mod tests;
