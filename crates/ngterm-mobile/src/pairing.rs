//! Pairing with a machine by the code that its screen shows (upstream's `ios/App/Hosts/Pairing.swift`):
//! `ngterm://host?…` ([`PairingCode`]), from the camera or from a link, so it is input that nobody checked.
//!
//! 1. The code's throwaway login installs this phone's key: `ngtermctl phone redeem` takes the key and the phone's name.
//! 2. A machine that confirms each phone sends six digits, which its own screen shows too, and waits for its user.
//! 3. The phone logs in with its own key. Only then is the host key pinned, and the app gets the machine to save.
//!
//! The code can only make the host key check stronger. A host key outside the code stops the pairing before any
//! authentication, and the user still confirms a listed one, as for a machine typed by hand
//! ([`crate::MobileEvent::HostKeyUnknown`]). The first login's host key holds for the login after it and for each retry.
//!
//! A machine that already installed the key takes the second login even when it refuses the used code, so a retry after a
//! lost answer pairs. Errors and logs never hold the code, its key or the digits.

#[cfg(test)]
pub(crate) mod tests;

use std::time::Duration;

use ngterm_core::phones::{PairingCode, PhoneKey};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::api::Machine;
use crate::transport::{
    ChannelEnd, ChannelOutput, ChannelReader, Connection, LoggedIn, Login, LoginError, LoginKey, Transport,
};

/// The command of the code's login. The machine's sshd runs its own forced command whatever this says.
pub const REDEEM: &str = "ngtermctl phone redeem";

/// The most bytes that a redeem's answer may have.
const ANSWER_LIMIT: usize = 64 * 1024;

/// What the app shows of a code before it starts to pair. The code's key stays out.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingOffer {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// The `SHA256:` fingerprints of the host keys that the code lists.
    pub fingerprints: Vec<String>,
    /// Whether the machine's user must confirm the phone.
    pub confirms: bool,
}

/// Reads a scanned code or an opened link; `None` when it is no pairing code of an ngterm machine.
#[uniffi::export]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "UniFFI passes the foreign side's arguments owned"
)]
pub fn read_pairing_code(text: String) -> Option<PairingOffer> {
    let code = PairingCode::parse(&text)?;
    Some(PairingOffer {
        host: code.host,
        port: code.port,
        user: code.user,
        fingerprints: code.fingerprints,
        confirms: code.confirm,
    })
}

/// A pairing that the app asks for ([`crate::MobileCore::pair`]).
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingRequest {
    /// The id that the machine gets. A retry keeps it; another code takes a new one.
    pub machine_id: String,
    /// The code's text.
    pub code: String,
    /// The [`crate::KeyVault`] id of the phone's key, ed25519 or ECDSA P-256.
    pub key_id: String,
    /// The phone's name, which the machine lists.
    pub device_name: String,
    /// The machines that the app has, so it does not pair one twice.
    pub machines: Vec<Machine>,
}

impl std::fmt::Debug for PairingRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // the code is a credential
        f.debug_struct("PairingRequest")
            .field("machine_id", &self.machine_id)
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

/// Where a pairing is ([`crate::MobileEvent::Pairing`]).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PairingStep {
    Connecting,
    /// No network leads to the machine yet; it is tried again for a short time. iOS answers so until the user permits
    /// the local network.
    WaitingForNetwork,
    /// The machine has the request, and did not send its digits yet.
    WaitingForHost,
    /// The machine's screen shows `digits` too, and its user decides.
    Confirming {
        digits: String,
    },
}

impl PairingStep {
    /// The step's name, for the log.
    #[must_use]
    pub fn class(&self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::WaitingForNetwork => "waiting-for-network",
            Self::WaitingForHost => "waiting-for-host",
            Self::Confirming { .. } => "confirming",
        }
    }
}

/// How a pairing ended.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PairingOutcome {
    /// The machine accepts the phone's key and its host key is pinned: the app saves `machine`.
    Paired {
        machine: Machine,
    },
    /// The app already has this machine, as `label`.
    Duplicate {
        label: String,
    },
    /// The text is no pairing code of an ngterm machine.
    NotACode,
    /// The machine does not take the code: used, expired or cancelled.
    CodeRefused,
    /// The machine's user declined, or did not answer in time. The code is used.
    NotConfirmed,
    /// The machine took the code, but does not accept the phone's key.
    KeyRefused,
    /// The machine offered a host key that the code does not list. There is no way past it.
    HostKeyNotInCode {
        offered: String,
    },
    /// The host key changed after this pairing's first login, or differs from the pinned one.
    HostKeyChanged {
        offered: String,
    },
    /// The user did not trust the host key.
    HostKeyNotTrusted,
    Unreachable {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

impl PairingOutcome {
    /// The outcome's name, for the log.
    #[must_use]
    pub fn class(&self) -> &'static str {
        match self {
            Self::Paired { .. } => "paired",
            Self::Duplicate { .. } => "duplicate",
            Self::NotACode => "not-a-code",
            Self::CodeRefused => "code-refused",
            Self::NotConfirmed => "not-confirmed",
            Self::KeyRefused => "key-refused",
            Self::HostKeyNotInCode { .. } => "host-key-not-in-code",
            Self::HostKeyChanged { .. } => "host-key-changed",
            Self::HostKeyNotTrusted => "host-key-not-trusted",
            Self::Unreachable { .. } => "unreachable",
            Self::Failed { .. } => "failed",
        }
    }
}

/// How long a pairing waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Timing {
    /// For the machine's answer, and for the digits of one that confirms.
    pub(crate) answer: Duration,
    /// For the machine's user: its two minutes and a margin.
    pub(crate) confirm: Duration,
    /// How long a machine that no network leads to is tried.
    pub(crate) network: Duration,
    /// The pause between those tries.
    pub(crate) pause: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            answer: Duration::from_secs(15),
            confirm: Duration::from_secs(150),
            network: Duration::from_secs(30),
            pause: Duration::from_secs(1),
        }
    }
}

/// What the code's login came to. Only a refusal and a decline are certain. After a lost answer the machine may hold
/// the key, so the phone's own login decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Redeemed {
    Landed,
    Refused,
    Declined,
    Unconfirmed,
}

/// One attempt of a pairing.
pub(crate) struct Attempt<'a, T> {
    pub(crate) transport: &'a T,
    pub(crate) request: &'a PairingRequest,
    pub(crate) code: &'a PairingCode,
    pub(crate) timing: Timing,
    pub(crate) step: &'a dyn Fn(PairingStep),
    /// Told the host key that the first login verified.
    pub(crate) verified: &'a dyn Fn(&str),
}

/// The key of `line` as `ngtermctl phone` takes it: with no comment, which is a name with spaces.
pub(crate) fn key_sent(line: &str) -> Result<String, String> {
    let key: Vec<&str> = line.split_whitespace().take(2).collect();
    PhoneKey::parse(&key.join(" "))
        .map(|key| key.line())
        .map_err(|refusal| refusal.to_string())
}

impl<T: Transport> Attempt<'_, T> {
    /// Pairs, `known` being the host key that an earlier attempt verified or the app pinned: the host key to pin.
    pub(crate) async fn run(&self, known: Option<String>) -> Result<String, Box<PairingOutcome>> {
        let Some(seed) = self.code.invite_seed.clone() else {
            return Err(PairingOutcome::CodeRefused.into());
        };
        // before the code is used: a key that cannot be read, or that no machine installs, leaves the code valid
        let key = self.own_key()?;
        (self.step)(PairingStep::Connecting);
        let (redeemed, host_key) = match self.reach(&self.login(LoginKey::Invite(seed), known.clone())).await {
            Ok(LoggedIn { connection, host_key }) => {
                let connection = Closing(connection);
                (self.verified)(&host_key);
                let redeemed = self.redeem(&connection.0, &key).await;
                drop(connection);
                (redeemed, Some(host_key))
            }
            Err(LoginError::KeyNotAccepted { host_key }) => {
                (self.verified)(&host_key);
                (Redeemed::Refused, Some(host_key))
            }
            // a machine that permits one key for each connection drops a refused login
            Err(LoginError::Closed(_)) if known.is_some() => (Redeemed::Refused, known),
            Err(error) => return Err(outcome(error).into()),
        };
        if redeemed == Redeemed::Declined {
            return Err(PairingOutcome::NotConfirmed.into());
        }
        (self.step)(PairingStep::Connecting);
        let own = self.login(LoginKey::Vault(self.request.key_id.clone()), host_key);
        match self.transport.log_in(&own).await {
            Ok(LoggedIn { connection, host_key }) => {
                drop(Closing(connection));
                Ok(host_key)
            }
            Err(LoginError::KeyNotAccepted { .. }) => Err(Box::new(match redeemed {
                Redeemed::Refused => PairingOutcome::CodeRefused,
                Redeemed::Unconfirmed => PairingOutcome::NotConfirmed,
                Redeemed::Landed | Redeemed::Declined => PairingOutcome::KeyRefused,
            })),
            Err(error) => Err(outcome(error).into()),
        }
    }

    /// The phone's key as the machine installs it, with no comment.
    fn own_key(&self) -> Result<String, Box<PairingOutcome>> {
        let failed = |reason| Box::new(PairingOutcome::Failed { reason });
        let line = self.transport.authorized_key(&self.request.key_id).map_err(failed)?;
        key_sent(&line).map_err(failed)
    }

    fn login(&self, key: LoginKey, known: Option<String>) -> Login {
        Login {
            machine_id: self.request.machine_id.clone(),
            host: self.code.host.clone(),
            port: self.code.port,
            user: self.code.user.clone(),
            key,
            listed: self.code.fingerprints.clone(),
            known,
        }
    }

    /// Logs in, and tries again for [`Timing::network`] while no network leads to the machine.
    async fn reach(&self, login: &Login) -> Result<LoggedIn<T::Connection>, LoginError> {
        let end = Instant::now() + self.timing.network;
        let mut waited = false;
        loop {
            match self.transport.log_in(login).await {
                Err(LoginError::NoRoute(_)) if Instant::now() + self.timing.pause < end => {
                    waited = true;
                    (self.step)(PairingStep::WaitingForNetwork);
                    tokio::time::sleep(self.timing.pause).await;
                }
                answer => {
                    if waited && answer.is_ok() {
                        (self.step)(PairingStep::Connecting);
                    }
                    return answer;
                }
            }
        }
    }

    async fn redeem(&self, connection: &T::Connection, key: &str) -> Redeemed {
        if self.code.confirm {
            (self.step)(PairingStep::WaitingForHost);
        }
        let request = json!({ "key": key, "name": self.request.device_name }).to_string();
        let mut replies = Replies::default();
        let status = self.exchange(connection, request.as_bytes(), &mut replies).await;
        if status == Some(0) {
            Redeemed::Landed
        } else if replies.declined {
            Redeemed::Declined
        } else if status.is_none() || replies.digits {
            if self.code.confirm {
                Redeemed::Unconfirmed
            } else {
                Redeemed::Landed
            }
        } else {
            Redeemed::Refused
        }
    }

    /// Sends `request` and reads the replies: the command's exit status, `None` when its answer was lost.
    async fn exchange(&self, connection: &T::Connection, request: &[u8], replies: &mut Replies) -> Option<u32> {
        let start = Instant::now();
        let first = start + self.timing.answer;
        let last = if self.code.confirm {
            start + self.timing.confirm
        } else {
            first
        };
        let mut channel = tokio::time::timeout_at(first, connection.exec(REDEEM, None))
            .await
            .ok()?
            .ok()?;
        // a channel already gone ends the read below
        let _ = channel.writer.write(request) && channel.writer.eof();
        let status = loop {
            let deadline = if replies.digits { last } else { first };
            match tokio::time::timeout_at(deadline, self.read(&mut channel.reader, replies)).await {
                Ok(Read::More) => {}
                Ok(Read::Ended(status)) => break status,
                Err(_) => break None,
            }
        };
        let _ = channel.writer.close();
        status
    }

    async fn read(&self, reader: &mut ChannelReader, replies: &mut Replies) -> Read {
        match reader.read().await {
            ChannelOutput::Data(bytes) => {
                if let Some(digits) = replies.take(&bytes) {
                    (self.step)(PairingStep::Confirming { digits });
                }
                if replies.size > ANSWER_LIMIT {
                    return Read::Ended(None);
                }
                Read::More
            }
            ChannelOutput::Stderr(_) => Read::More,
            ChannelOutput::End(ChannelEnd::Exit { code, .. }) => Read::Ended(code),
            ChannelOutput::End(ChannelEnd::Lost(_)) => Read::Ended(None),
        }
    }
}

/// A login's connection, closed when the pairing is done with it, cancelled or not.
struct Closing<C: Connection>(C);

impl<C: Connection> Drop for Closing<C> {
    fn drop(&mut self) {
        self.0.close();
    }
}

enum Read {
    More,
    Ended(Option<u32>),
}

/// What a login's failure ends a pairing as, when nothing else explains it.
fn outcome(error: LoginError) -> PairingOutcome {
    match error {
        LoginError::HostKeyChanged { offered } => PairingOutcome::HostKeyChanged { offered },
        LoginError::HostKeyNotInCode { offered } => PairingOutcome::HostKeyNotInCode { offered },
        LoginError::HostKeyNotTrusted => PairingOutcome::HostKeyNotTrusted,
        LoginError::KeyNotAccepted { .. } => PairingOutcome::KeyRefused,
        LoginError::NoRoute(reason) | LoginError::Unreachable(reason) => PairingOutcome::Unreachable { reason },
        LoginError::Closed(reason) | LoginError::NoKey(reason) => PairingOutcome::Failed { reason },
    }
}

/// The JSON lines that `phone redeem` prints: the digits of a machine that confirms, then the outcome.
#[derive(Debug, Default)]
struct Replies {
    partial: Vec<u8>,
    size: usize,
    /// Whether the digits came. Only the first ones count.
    digits: bool,
    declined: bool,
}

impl Replies {
    /// Takes more output; the digits, when it completes the line that has them.
    fn take(&mut self, bytes: &[u8]) -> Option<String> {
        self.size += bytes.len();
        self.partial.extend_from_slice(bytes);
        let mut found = None;
        while let Some(at) = self.partial.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=at).collect();
            found = found.or(self.line(&line));
        }
        found
    }

    fn line(&mut self, line: &[u8]) -> Option<String> {
        let reply: Value = serde_json::from_slice(line).ok()?;
        self.declined |= reply.get("confirmed") == Some(&Value::Bool(false));
        let digits = reply.get("confirm")?.as_str()?;
        if self.digits || digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        self.digits = true;
        Some(digits.to_owned())
    }
}

/// The machine that `request` makes once `code` paired it.
pub(crate) fn paired_machine(request: &PairingRequest, code: &PairingCode) -> Machine {
    Machine {
        id: request.machine_id.clone(),
        label: label(&code.host).to_owned(),
        host: code.host.clone(),
        port: code.port,
        user: code.user.clone(),
        key_id: request.key_id.clone(),
        connect_timeout_secs: None,
    }
}

/// The first label of a DNS name, or an address itself.
fn label(host: &str) -> &str {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    host.split('.').next().unwrap_or(host)
}

/// The label of the machine in `machines` that `code` names.
pub(crate) fn duplicate(machines: &[Machine], code: &PairingCode) -> Option<String> {
    machines
        .iter()
        .find(|machine| {
            machine.host.eq_ignore_ascii_case(&code.host) && machine.port == code.port && machine.user == code.user
        })
        .map(|machine| machine.label.clone())
}
