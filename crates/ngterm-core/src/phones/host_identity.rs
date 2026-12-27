//! What a phone needs to reach this host (upstream's `HostIdentity`): the `authorized_keys` file sshd reads, the
//! addresses the phone could dial, and which of the host's own keys answer there. Each probe is a child process with a
//! time limit, which a caller can replace.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use sha2::{Digest as _, Sha256};

use super::code::{PairingCode, is_dialable};
use super::sshd::is_executable;
use super::wire::typed_blob;
use crate::command_restore::shell_quoted_line;
use crate::paths::Env;
use crate::remote::tree::{ProcessRemoteRunner, RemoteCommandResult, RemoteCommandRunner as _};

/// The file that Windows' sshd reads for each administrator, in place of the one in the home directory.
pub(super) const ADMINISTRATORS_KEYS: &str = "administrators_authorized_keys";
/// How Windows' sshd names `%ProgramData%` in its config.
const PROGRAM_DATA: &str = "__PROGRAMDATA__";
/// A directory that stands in for the home and for sshd's own directory, with its `sshd_config`: a test or a demo never
/// edits the user's own keys file.
const FIXTURE: &str = "NGTERM_SSH_FIXTURE";
const PROBE_DEADLINE: Duration = Duration::from_secs(5);
/// How long codes can use a scan that shows a key of this host. sshd shuts out an address after about 15 s worth of scans
/// (`PerSourcePenalties`), at one second for each connection.
const FRESH: Duration = Duration::from_secs(15);
/// The key types a phone checks.
const HOST_KEY_TYPES: [&str; 4] = [
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
];
pub(super) const DEFAULT_PORT: u16 = 22;

/// Runs a probe; `None` when it could not start or did not end in time.
type Run = Arc<dyn Fn(&[String]) -> Option<RemoteCommandResult> + Send + Sync>;

/// What sshd reports for this user. A client's own address can still match other rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub ports: Vec<u16>,
    pub host_keys: Vec<String>,
    pub authorized_keys_files: Vec<String>,
    /// sshd's `ForceCommand`, which would run in place of a pairing key's own command.
    pub force_command: Option<String>,
    /// False only when sshd reports `PermitTunnel no`: OpenSSH before 10.6 lets a `restrict` key open a tunnel.
    pub permit_tunnel: bool,
    /// The hosts of sshd's `ListenAddress` lines.
    pub listen_addresses: Vec<String>,
}

/// Why there is no code for an address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unconfirmed {
    #[error("no ssh server answered at {address} port {port}")]
    NoListener { address: String, port: u16 },
    /// Another ssh server, Tailscale SSH, or RSA keys only.
    #[error("the ssh server at {address} port {port} presented none of this host's ed25519 or ECDSA keys")]
    NoUsableKey { address: String, port: u16 },
    #[error("this host's public key files could not be read")]
    NoKeyFiles,
}

/// The code for an address, or why there is none, with the fingerprints of the host's key files to check by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pairing {
    Code(PairingCode),
    Unconfirmed(Unconfirmed, Vec<String>),
}

/// A scan that ended, with the usable keys that the listener presented; no list when none answered.
struct Scan {
    ended: Instant,
    keys: Option<Vec<Vec<u8>>>,
}

/// The last scan of an address and port, locked while the next one runs.
type LastScan = Arc<Mutex<Option<Scan>>>;

/// See the module docs.
#[derive(Clone)]
pub struct HostIdentity {
    user: String,
    home: PathBuf,
    /// Where sshd keeps its host keys.
    key_directory: PathBuf,
    keys_file: PathBuf,
    /// The program each sshd query runs: the system's by its name, or an absolute path.
    sshd: String,
    /// The config each query reads in place of sshd's own.
    sshd_config: Option<String>,
    /// A fixture offers only the addresses that its private sshd listens on.
    listened_only: bool,
    remedies: Remedies,
    run: Run,
    /// Shared by all clones.
    scans: Arc<Mutex<HashMap<(String, u16), LastScan>>>,
}

/// Where the user pairs, so what a refusal tells them to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Remedies {
    Command,
    Settings,
}

impl fmt::Debug for HostIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostIdentity")
            .field("user", &self.user)
            .field("keys_file", &self.keys_file)
            .field("sshd", &self.sshd)
            .field("sshd_config", &self.sshd_config)
            .finish_non_exhaustive()
    }
}

impl HostIdentity {
    /// `user` with the keys file in `home`, on a host whose sshd keeps its keys in `key_directory`.
    #[must_use]
    pub fn new(user: &str, home: impl Into<PathBuf>, key_directory: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            user: user.to_owned(),
            keys_file: home.join(".ssh").join("authorized_keys"),
            home,
            key_directory: key_directory.into(),
            sshd: "sshd".to_owned(),
            sshd_config: None,
            listened_only: false,
            remedies: Remedies::Command,
            run: Arc::new(run_bounded),
            scans: Arc::default(),
        }
    }

    /// The same host with `run` in place of its probes.
    #[must_use]
    pub fn running(mut self, run: impl Fn(&[String]) -> Option<RemoteCommandResult> + Send + Sync + 'static) -> Self {
        self.run = Arc::new(run);
        self
    }

    /// The same host with the settings that `sshd` reads from `config`; `None` is that sshd's own default.
    #[must_use]
    pub fn serving(mut self, sshd: Option<&str>, config: Option<&str>) -> Self {
        sshd.unwrap_or("sshd").clone_into(&mut self.sshd);
        self.sshd_config = config.map(str::to_owned);
        self
    }

    /// The same host for Settings > Phones: a refusal names its fields, not the options of `phone pair`.
    #[must_use]
    pub fn in_settings(mut self) -> Self {
        self.remedies = Remedies::Settings;
        self
    }

    /// This process's user, with the home directory sshd uses whatever `HOME` says, or `NGTERM_SSH_FIXTURE`'s.
    #[must_use]
    pub fn current(env: &dyn Env) -> Self {
        let account = account(env);
        if let Some(fixture) = env.var(FIXTURE).filter(|path| !path.is_empty()) {
            let fixture = std::path::absolute(&fixture).unwrap_or_else(|_| fixture.into());
            let config = fixture.join("sshd_config").to_string_lossy().into_owned();
            let mut identity = Self::new(&account.user, fixture.clone(), fixture).serving(None, Some(&config));
            identity.listened_only = true;
            return identity;
        }
        let mut identity = Self::new(&account.user, account.home, ssh_directory(env));
        if account.administrator {
            identity.keys_file = identity.key_directory.join(ADMINISTRATORS_KEYS);
        }
        identity
    }

    #[must_use]
    pub fn user(&self) -> &str {
        &self.user
    }

    /// The file ngterm edits: `~/.ssh/authorized_keys`, or the one a Windows administrator's logins read.
    #[must_use]
    pub fn keys_file(&self) -> &Path {
        &self.keys_file
    }

    /// Runs `argv` within the probes' time limit.
    pub(super) fn run(&self, argv: &[&str]) -> Option<RemoteCommandResult> {
        let argv: Vec<String> = argv.iter().map(|&word| word.to_owned()).collect();
        (self.run)(&argv)
    }

    /// sshd's settings for this user on the local `address` and `port`, by default sshd's own; `None` when sshd answers
    /// nothing. sshd refuses a `Match` rule that needs the client's address, which leaves the global settings.
    #[must_use]
    pub fn config(&self, address: Option<&str>, port: Option<u16>) -> Option<Config> {
        let global = self.query(&["-G"]).ok();
        let own = global.as_ref().and_then(|config| config.ports.first().copied());
        self.matched_config(address, port.or(own).or(Some(DEFAULT_PORT)))
            .ok()
            .or(global)
    }

    /// [`Self::config`] with no fallback to the global settings: only what sshd says once it applied this user's `Match`
    /// rules, which takes `-G`, so OpenSSH 9.3. With no `port`, sshd refuses a config whose rules depend on it. The error
    /// is what sshd said when it refused.
    pub(super) fn matched_config(&self, address: Option<&str>, port: Option<u16>) -> Result<Config, Option<String>> {
        self.query(&["-G", "-T", "-C", &self.connection(address, port)])
    }

    /// Why there is no code after sshd refused [`Self::matched_config`] and `said` why, with what the user can do.
    pub(super) fn unreported(&self, address: &str, port: Option<u16>, said: Option<&str>) -> String {
        let at = port.map(|port| format!(" for port {port}")).unwrap_or_default();
        let because = said.map(|said| format!(": {said}")).unwrap_or_default();
        let remedy = said
            .and_then(|said| self.remedy(address, port, said))
            .unwrap_or_default();
        format!(
            "sshd did not report {}'s settings{at}, which pairing needs to confirm the code's login can run only its own \
             command{because}{remedy}",
            self.user
        )
    }

    fn remedy(&self, address: &str, port: Option<u16>, said: &str) -> Option<String> {
        // Fedora, RHEL and openSUSE let root alone read sshd's config
        if said.contains("Permission denied") {
            let query = self.matched_query(Some(address), port);
            let (ask_port, use_report) = match self.remedies {
                Remedies::Command => (
                    " If it says that lport is missing, run phone pair with --port and the port of sshd first, and use \
                     the command that it gives.",
                    "Then run phone pair again with the same options, but with that file as --sshd-config.",
                ),
                Remedies::Settings => (
                    " If it says that lport is missing, turn on the non-standard ssh server, set the program and the \
                     port of sshd, and use the command that this window then gives.",
                    "Then turn on the non-standard ssh server, and set the program of sshd and that file as its config.",
                ),
            };
            let ask_port = if port.is_none() { ask_port } else { "" };
            return Some(format!(
                "; run `{query}` with administrator rights and write what it prints to a file.{ask_port} {use_report} \
                 Make a new file for another address or port, and after each change of sshd's config"
            ));
        }
        let config = self.sshd_config.as_ref().filter(|_| said.contains(" line "))?;
        let again = match self.remedies {
            Remedies::Command => "run phone pair again",
            Remedies::Settings => "open Add Phone again",
        };
        Some(format!(
            "; if {config} is a report that sshd printed, a value with a space has no quotes there. Put double quotes \
             around the value in the line that sshd names, and {again}"
        ))
    }

    /// The command line of [`Self::matched_config`] for the shell of somebody who can read what this user cannot.
    fn matched_query(&self, address: Option<&str>, port: Option<u16>) -> String {
        let plain = |word: &str| {
            word.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c))
        };
        self.sshd_argv(&["-G", "-T", "-C", &self.connection(address, port)])
            .into_iter()
            .map(|word| {
                // cmd.exe reads no single quotes
                if cfg!(windows) || plain(word) {
                    word.to_owned()
                } else {
                    shell_quoted_line(&[word])
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn connection(&self, address: Option<&str>, port: Option<u16>) -> String {
        let lport = port.map(|port| format!(",lport={port}")).unwrap_or_default();
        let spec = format!("user={}{lport}", self.user);
        match address.filter(|address| address.parse::<std::net::IpAddr>().is_ok()) {
            Some(address) => format!("{spec},laddr={address}"),
            None => spec,
        }
    }

    fn sshd_argv<'a>(&'a self, arguments: &[&'a str]) -> Vec<&'a str> {
        let mut argv = vec![self.sshd.as_str()];
        if let Some(config) = &self.sshd_config {
            argv.extend(["-f", config]);
        }
        argv.extend(arguments);
        argv
    }

    fn query(&self, arguments: &[&str]) -> Result<Config, Option<String>> {
        let output = self.run(&self.sshd_argv(arguments)).ok_or(None)?;
        if output.status != 0 {
            return Err(diagnostic(&output.stderr));
        }
        parse_config(&output.stdout).ok_or(None)
    }

    /// Why a key in `file` would not let a phone in: sshd reads other files for this user. `None` when sshd reads it, or
    /// when that cannot be told.
    #[must_use]
    pub fn keys_file_refusal(&self, file: &Path, config: Option<&Config>) -> Option<String> {
        let files = &config?.authorized_keys_files;
        if files.iter().any(|entry| same_path(&self.expanded(entry), file)) {
            return None;
        }
        let named = if files.is_empty() {
            "none".to_owned()
        } else {
            files.join(" ")
        };
        Some(format!(
            "sshd reads AuthorizedKeysFile {named} for {}, not {}",
            self.user,
            file.display()
        ))
    }

    /// The path of a config entry, as sshd expands it: `%h`, `%u`, `%%`, Windows' name for `%ProgramData%`, and a relative
    /// path under the home.
    fn expanded(&self, entry: &str) -> PathBuf {
        let mut path = String::new();
        let rest = match (entry.strip_prefix(PROGRAM_DATA), self.key_directory.parent()) {
            (Some(rest), Some(program_data)) => {
                path.push_str(&program_data.to_string_lossy());
                rest
            }
            _ => entry,
        };
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                path.push(c);
                continue;
            }
            match chars.next() {
                Some('h') => path.push_str(&self.home.to_string_lossy()),
                Some('u') => path.push_str(&self.user),
                Some('%') | None => path.push('%'),
                Some(other) => path.extend(['%', other]),
            }
        }
        self.home.join(path)
    }

    /// Whether an ssh server at `address` and `port` presents an ed25519, ECDSA or RSA host key. If none does, codes for
    /// each address on `port` ask the server again.
    #[must_use]
    pub fn answers(&self, address: &str, port: u16) -> bool {
        let answered = self.scan(address, port, |_| false).is_some();
        if !answered {
            let mut scans = self.scans.lock().unwrap_or_else(PoisonError::into_inner);
            scans.retain(|(_, scanned), _| *scanned != port);
        }
        answered
    }

    /// The code for `address` and `port` when an ssh server there presents one of this host's ed25519 or ECDSA keys. The
    /// code names exactly those.
    #[must_use]
    pub fn pairing(&self, address: &str, port: u16, config: Option<&Config>) -> Pairing {
        // the scan goes first: macOS writes the host key files on the first connection after Remote Login is on
        let scanned = self.scan(address, port, |shown| {
            self.host_keys(config).iter().any(|key| shown.contains(key))
        });
        let keys = self.host_keys(config);
        let all = || keys.iter().map(|key| fingerprint(key)).collect();
        if keys.is_empty() {
            return Pairing::Unconfirmed(Unconfirmed::NoKeyFiles, Vec::new());
        }
        let address = address.to_owned();
        let Some(scanned) = scanned else {
            return Pairing::Unconfirmed(Unconfirmed::NoListener { address, port }, all());
        };
        let fingerprints: Vec<String> = keys
            .iter()
            .filter(|key| scanned.contains(key))
            .map(|key| fingerprint(key))
            .collect();
        if fingerprints.is_empty() {
            return Pairing::Unconfirmed(Unconfirmed::NoUsableKey { address, port }, all());
        }
        Pairing::Code(PairingCode {
            host: address,
            port,
            user: self.user.clone(),
            fingerprints,
            invite_seed: None,
            confirm: false,
        })
    }

    /// The keys in the host's public key files, those sshd names or else each one in its directory.
    fn host_keys(&self, config: Option<&Config>) -> Vec<Vec<u8>> {
        let configured = config.map(|config| config.host_keys.as_slice()).unwrap_or_default();
        let mut files: Vec<PathBuf> = configured
            .iter()
            .map(|file| self.expanded(&format!("{}.pub", file.replace('%', "%%"))))
            .collect();
        if files.is_empty() {
            files = std::fs::read_dir(&self.key_directory)
                .into_iter()
                .flatten()
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    name.starts_with("ssh_host_") && name.ends_with("_key.pub")
                })
                .collect();
            files.sort();
        }
        files
            .iter()
            .filter_map(|file| host_key(&std::fs::read_to_string(file).ok()?))
            .collect()
    }

    /// The usable keys the listener presented; `None` when nothing answered with an ed25519, ECDSA or RSA key. A kept
    /// scan is used again if it is [`FRESH`] and its keys are `enough`, or if it ended after this call began.
    fn scan(&self, address: &str, port: u16, enough: impl Fn(&[Vec<u8>]) -> bool) -> Option<Vec<Vec<u8>>> {
        if !is_dialable(address) {
            return None;
        }
        let asked = Instant::now();
        let last = {
            let mut scans = self.scans.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(scans.entry((address.to_owned(), port)).or_default())
        };
        let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(Scan { ended, keys }) = &*last
            && (*ended > asked || (ended.elapsed() < FRESH && keys.as_deref().is_some_and(enough)))
        {
            return keys.clone();
        }
        // ssh-keyscan connects once for each type, and sshd refuses a client with many connections
        let keys = self
            .presented(address, port, "ed25519,ecdsa")
            .or_else(|| self.presented(address, port, "rsa"));
        *last = Some(Scan {
            ended: Instant::now(),
            keys: keys.clone(),
        });
        keys
    }

    /// The usable ones of the keys of `types` that the listener presents; `None` when it presents none of `types`.
    fn presented(&self, address: &str, port: u16, types: &str) -> Option<Vec<Vec<u8>>> {
        let port = port.to_string();
        let output = self.run(&["ssh-keyscan", "-T", "3", "-t", types, "-p", &port, address])?;
        let presented: Vec<&str> = output
            .stdout
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_once(' ').map(|(_, key)| key))
            .filter(|key| key.contains(' '))
            .collect();
        (!presented.is_empty()).then(|| presented.into_iter().filter_map(host_key).collect())
    }

    /// What a phone could dial: the Tailscale name, the host name, then this host's addresses other than loopback and
    /// link-local.
    #[must_use]
    pub fn addresses(&self) -> Vec<String> {
        let mut found: Vec<String> = if self.listened_only {
            self.config(None, None)
                .map(|config| config.listen_addresses)
                .unwrap_or_default()
                .into_iter()
                .filter(|host| host != "0.0.0.0" && host != "::")
                .collect()
        } else {
            self.tailscale_name()
                .into_iter()
                .chain(host_name())
                .chain(interface_addresses())
                .collect()
        };
        let mut seen = std::collections::HashSet::new();
        found.retain(|address| seen.insert(address.clone()));
        if found.is_empty() {
            found.push("127.0.0.1".to_owned());
        }
        found
    }

    fn tailscale_name(&self) -> Option<String> {
        let output = ["tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"]
            .iter()
            .find_map(|program| self.run(&[program, "status", "--json"]))
            .filter(|output| output.status == 0)?;
        let status: serde_json::Value = serde_json::from_str(&output.stdout).ok()?;
        let name = status["Self"]["DNSName"].as_str()?.trim_end_matches('.');
        (!name.is_empty()).then(|| name.to_owned())
    }
}

/// The blob of `TYPE BASE64 …` when it is a key a phone checks.
fn host_key(text: &str) -> Option<Vec<u8>> {
    let mut fields = text.split_whitespace();
    let kind = fields.next().filter(|kind| HOST_KEY_TYPES.contains(kind))?;
    typed_blob(kind, fields.next()?)
}

/// The fingerprint of a key, as ssh-keygen prints it.
fn fingerprint(blob: &[u8]) -> String {
    format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(blob)))
}

fn same_path(one: &Path, other: &Path) -> bool {
    // the components leave out `.` and repeated separators
    let (one, other): (PathBuf, PathBuf) = (one.components().collect(), other.components().collect());
    if cfg!(windows) {
        one.as_os_str().eq_ignore_ascii_case(other.as_os_str())
    } else {
        one == other
    }
}

/// What sshd said, up to an old sshd's usage text: a warning can come before the line that says why it failed.
fn diagnostic(stderr: &str) -> Option<String> {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with("usage:"))
        .filter(|line| !line.is_empty())
        .collect();
    (!lines.is_empty()).then(|| lines.join("; "))
}

/// What `sshd -G` printed; `None` when it names no port, so is no config.
fn parse_config(text: &str) -> Option<Config> {
    let mut config = Config {
        ports: Vec::new(),
        host_keys: Vec::new(),
        authorized_keys_files: Vec::new(),
        force_command: None,
        permit_tunnel: true,
        listen_addresses: Vec::new(),
    };
    for line in text.lines() {
        let Some((keyword, value)) = line.trim().split_once(' ') else {
            continue;
        };
        let value = value.trim();
        let is_none = value.eq_ignore_ascii_case("none");
        match keyword.to_ascii_lowercase().as_str() {
            "port" => config.ports.extend(value.parse::<u16>()),
            "hostkey" => config.host_keys.push(value.to_owned()),
            "authorizedkeysfile" if !is_none => {
                config.authorized_keys_files = value.split_whitespace().map(str::to_owned).collect();
            }
            "listenaddress" => config.listen_addresses.push(listen_host(value).to_owned()),
            "permittunnel" => config.permit_tunnel = !value.eq_ignore_ascii_case("no"),
            "forcecommand" if !is_none => config.force_command = Some(value.to_owned()),
            _ => {}
        }
    }
    (!config.ports.is_empty()).then_some(config)
}

fn listen_host(spec: &str) -> &str {
    match spec.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => spec.rsplit_once(':').map_or(spec, |(host, _)| host),
    }
}

/// This host's name, if it has one.
fn host_name() -> Option<String> {
    #[cfg(unix)]
    let name = {
        let mut buffer = [0_u8; 256];
        // SAFETY: the buffer is writable for the length given.
        let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        let name = std::ffi::CStr::from_bytes_until_nul(&buffer).ok()?;
        (status == 0).then(|| name.to_string_lossy().into_owned())
    };
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok();
    name.filter(|name| !name.is_empty())
}

fn interface_addresses() -> Vec<String> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .map(|interface| interface.ip())
        .filter(|address| {
            !address.is_loopback()
                && match address {
                    std::net::IpAddr::V4(address) => !address.is_link_local(),
                    std::net::IpAddr::V6(address) => !address.is_unicast_link_local(),
                }
        })
        .map(|address| address.to_string())
        .collect()
}

struct Account {
    user: String,
    home: PathBuf,
    administrator: bool,
}

/// This user in the password database, which is where sshd takes the home from.
#[cfg(unix)]
fn account(env: &dyn Env) -> Account {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt as _;

    let mut buffer = vec![0; 16 * 1024];
    // SAFETY: `passwd` is pointers and integers, for which all-zero is a valid value.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    // SAFETY: `getuid` takes nothing and cannot fail.
    let uid = unsafe { libc::getuid() };
    // SAFETY: each pointer is to a live local, and the length is the buffer's.
    let status = unsafe { libc::getpwuid_r(uid, &raw mut entry, buffer.as_mut_ptr(), buffer.len(), &raw mut found) };
    if status != 0 || found.is_null() {
        let user = env.var("USER").unwrap_or_default().to_string_lossy().into_owned();
        return Account {
            user,
            home: env.passwd_home().unwrap_or_default(),
            administrator: false,
        };
    }
    // SAFETY: a found entry's name is a NUL-terminated string in `buffer`, which is alive.
    let user = unsafe { CStr::from_ptr(entry.pw_name) };
    // SAFETY: as above, for its home directory.
    let home = unsafe { CStr::from_ptr(entry.pw_dir) };
    Account {
        user: user.to_string_lossy().into_owned(),
        home: OsStr::from_bytes(home.to_bytes()).into(),
        administrator: false,
    }
}

/// This user as sshd names it: `DOMAIN\user` for an account that is not this machine's own.
#[cfg(windows)]
fn account(env: &dyn Env) -> Account {
    let variable = |name| env.var(name).unwrap_or_default().to_string_lossy().into_owned();
    let (user, domain) = (variable("USERNAME"), variable("USERDOMAIN"));
    let local = domain.is_empty() || domain.eq_ignore_ascii_case(&variable("COMPUTERNAME"));
    Account {
        user: if local { user } else { format!(r"{domain}\{user}") },
        home: env.passwd_home().unwrap_or_default(),
        administrator: crate::owner_only::is_administrator().unwrap_or(false),
    }
}

/// Where the system's sshd keeps its config and keys.
#[cfg(unix)]
fn ssh_directory(_env: &dyn Env) -> PathBuf {
    PathBuf::from("/etc/ssh")
}

#[cfg(windows)]
fn ssh_directory(env: &dyn Env) -> PathBuf {
    let program_data = env.var("ProgramData").map(PathBuf::from);
    program_data
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("ssh")
}

/// Runs `argv` with its program found by [`executable`], stdin closed; `None` when it is not installed, could not start
/// or did not end in time.
fn run_bounded(argv: &[String]) -> Option<RemoteCommandResult> {
    let (name, arguments) = argv.split_first()?;
    let program = executable(name)?.to_str()?.to_owned();
    let argv: Vec<String> = std::iter::once(program).chain(arguments.iter().cloned()).collect();
    Some(ProcessRemoteRunner.run(&argv, PROBE_DEADLINE)).filter(|output| output.status != -1)
}

/// The program `name`: the system's own copy first, since an sshd earlier on `PATH` reads another config.
fn executable(name: &str) -> Option<PathBuf> {
    if Path::new(name).is_absolute() {
        return Some(PathBuf::from(name)).filter(|path| is_executable(path));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let (first, last) = system_directories();
    first
        .into_iter()
        .chain(std::env::split_paths(&path))
        .chain(last)
        .map(|directory| directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .find(|path| is_executable(path))
}

/// The directories to look in before `PATH` and after it.
#[cfg(unix)]
fn system_directories() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let paths = |paths: &[&str]| paths.iter().map(PathBuf::from).collect();
    (
        paths(&["/usr/sbin", "/usr/bin", "/run/current-system/sw/bin"]),
        paths(&["/usr/local/sbin", "/usr/local/bin", "/opt/homebrew/bin"]),
    )
}

#[cfg(windows)]
fn system_directories() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let under = |variable: &str, folder: &str| Some(PathBuf::from(std::env::var_os(variable)?).join(folder));
    let first = [
        under("SystemRoot", r"System32\OpenSSH"),
        under("ProgramFiles", "OpenSSH"),
    ];
    (
        first.into_iter().flatten().collect(),
        under("ProgramFiles", "Tailscale").into_iter().collect(),
    )
}

#[cfg(test)]
#[path = "host_identity_tests.rs"]
mod tests;
