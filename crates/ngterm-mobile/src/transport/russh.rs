//! The app's [`Transport`]: ssh through russh, one connection per machine, authenticated with the machine's key from
//! the [`KeyVault`] and checked against the host key pinned in the [`HostKeyStore`] (trust on first use).
//!
//! A connect resolves and reaches the machine within [`Timing::connect`], with keepalives once it is up. The host key
//! decides whether the handshake goes on:
//!
//! - pinned and offered: it goes on;
//! - pinned and another offered: [`MobileEvent::HostKeyChanged`], and the connect fails (removing the pin is the
//!   app's deliberate act, never this module's);
//! - none pinned: [`MobileEvent::HostKeyUnknown`], and the connect waits up to [`Timing::confirm`] for the app's
//!   [`Transport::answer_host_key`]. Trusting the offered fingerprint pins it through [`HostKeyStore::pin`] and the
//!   handshake goes on; a refusal, another fingerprint, the wait running out, or the connect being dropped (a
//!   disconnect, an edit) ends it. An answer is a statement about a key for a machine, not about one attempt: it
//!   settles whichever connect of that machine is waiting on that same key.
//!
//! A machine may also ask the user to sign in elsewhere before it answers the client's key: it sends an ssh banner
//! with a link and holds authentication until the user has signed in at it in a browser (Tailscale SSH does so for a
//! node its policy puts under a `check` rule, and waits up to 30 minutes). A banner with an http(s) link holds the
//! connect's network deadline off: from then the connect waits up to [`Timing::sign_in`] for authentication to finish,
//! and fails with [`SIGN_IN_UNFINISHED`] once that passes. A machine still holding it [`Timing::sign_in_grace`] after
//! the banner is asking for a sign-in, not only showing a link (a policy page, say): the connect then tells the app with
//! [`MobileEvent::SignInRequested`] (again for each later banner with a link). The event comes from the connect itself,
//! so a connect that is over (connected, failed, cancelled or overtaken) raises none. The wait ends with the
//! connect's outcome, which the app learns as the machine's next [`MobileEvent::MachineState`]. A banner without a
//! link changes nothing.
//!
//! A changed key, a key the user did not trust and a client key the machine does not accept fail the connect as
//! [`TransportError::Refused`], which a retry won't fix; every other failure is [`TransportError::Unreachable`].
//!
//! [`HostKeyStore::pinned`] is the only authority on the pin: the [`Machine`] record carries none, so removing a pin
//! from the store is never undone by a stale record.
//!
//! A pairing logs in through [`Transport::log_in`]: the host key passes only when the pairing code lists it and it is the
//! known one, or the user confirms it with the same question as above. Such a login never pins; the pairing does that
//! once the machine accepts the app's own key.
//!
//! Each exec channel is bridged to the core's [`Channel`] by two tasks: one copies the machine's output into the
//! [`ChannelPeer`], one copies the core's input to ssh. russh hands every channel's messages over from one session loop
//! and opens ssh's window as data arrives, not as it is read, so the output task never stops taking them: a reader
//! that is behind would hold up the whole connection. It holds what the reader has not taken, up to
//! [`OUTPUT_BUDGET`], and closes a channel whose reader falls further behind ([`ChannelEnd::Lost`],
//! [`OUTPUT_OVERRUN`]).
//!
//! A channel that closes after an exit status ends as [`ChannelEnd::Exit`]; one that closes without it ends as
//! [`ChannelEnd::Lost`] ([`PEER_GONE`]), one the core closed as [`ChannelEnd::Lost`] ([`CHANNEL_CLOSED`]: russh drops
//! the machine's answering close), one whose connection was closed as [`ChannelEnd::Lost`] with
//! [`TransportError::Closed`]'s text, and one whose connection went away as [`ChannelEnd::Lost`] ([`CONNECTION_LOST`]).
//! A channel whose writers are all gone still delivers its output, and is closed once its reader is gone too.
//!
//! A connection's [`Connection::lost`] resolves when russh's session ends: closed by the core, said goodbye to by the
//! machine, or dropped (the socket failed, [`KEEPALIVE_MAX`] keepalives went unanswered).

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ::russh::client::{self, AuthResult, Handle, Msg};
use ::russh::keys::{HashAlg, PrivateKeyWithHashAlg};
use ::russh::{ChannelMsg, ChannelOpenFailure, Disconnect, Sig};

use ngterm_core::remote::connect_timeout::{DEFAULT_SECONDS, MAX_SECONDS};
use ngterm_term::GridSize;
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::Instant;
use zeroize::Zeroizing;

use super::{
    Backlog, Channel, ChannelEnd, ChannelInput, ChannelOutput, ChannelPeer, Connection, HostKeyVerdict, Learned,
    LoggedIn, Login, LoginError, LoginKey, PEER_GONE, Transport, TransportError,
};
use crate::api::{EventSink, HostKeyStore, KeyVault, Machine, MobileEvent};
use crate::applog::{self, tag};
use crate::keys;
use crate::note;

/// Why a channel ended when its connection went away under it.
pub const CONNECTION_LOST: &str = "the connection was lost";
/// Why a channel ended when the core closed it.
pub const CHANNEL_CLOSED: &str = "the channel was closed";
/// Why a channel ended when its reader fell more than [`OUTPUT_BUDGET`] behind.
pub const OUTPUT_OVERRUN: &str = "the channel's output was not read in time";
/// Output a channel holds for a reader that is behind, on top of its queue's [`super::CHANNEL_DEPTH`] chunks; past
/// it the channel is closed rather than hold up the connection's other channels.
pub const OUTPUT_BUDGET: usize = 8 * 1024 * 1024;
/// The `TERM` a pane's pty is requested with: one every server's terminfo knows.
pub const PTY_TERM: &str = "xterm-256color";

/// How long a connect and a connection wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// Reaching the machine: resolving, connecting, the handshake and authentication: the app-wide value a connect
    /// starts with ([`ConnectTimeout`]), and a machine may set its own; not counting the wait for the
    /// user's answer about an unknown host key, and given up for [`Timing::sign_in`] once the machine sends a banner
    /// with a link (before the app is told, which waits for [`Timing::sign_in_grace`]).
    pub connect: Duration,
    /// How long a connect waits for the answer about an unknown host key.
    pub confirm: Duration,
    /// How long a connect waits for authentication once the machine sent a link to sign in at: the user's time to
    /// open it, sign in and come back. Tailscale SSH holds a `check` for 30 minutes; ten are plenty for a person and
    /// don't leave a forgotten connect hanging for half an hour.
    pub sign_in: Duration,
    /// How long authentication must stay unanswered after a banner with a link before the user is asked to sign in.
    pub sign_in_grace: Duration,
    /// Quiet time after which a keepalive is sent; [`KEEPALIVE_MAX`] unanswered ones close the connection.
    pub keepalive: Duration,
}

/// The app-wide connect timeout ([`Timing::connect`]), which the app may change while connects run; a machine's own
/// ([`Machine::connect_timeout_secs`]) wins over it.
#[derive(Debug, Clone)]
pub struct ConnectTimeout(Arc<AtomicU64>);

impl Default for ConnectTimeout {
    fn default() -> Self {
        Self::of(Timing::default().connect)
    }
}

impl ConnectTimeout {
    fn of(limit: Duration) -> Self {
        Self(Arc::new(AtomicU64::new(
            u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
        )))
    }

    fn valid(secs: u32) -> bool {
        (1..=MAX_SECONDS).contains(&secs)
    }

    /// Sets the app-wide value; one outside 1 to [`MAX_SECONDS`] sets [`DEFAULT_SECONDS`].
    pub fn set_secs(&self, secs: u32) {
        let secs = if Self::valid(secs) {
            secs
        } else {
            note!(WARN, tag::SSH, "connect timeout out of range", secs = secs);
            DEFAULT_SECONDS
        };
        self.0.store(u64::from(secs) * 1000, Ordering::Relaxed);
    }

    /// The app-wide value in whole seconds.
    #[must_use]
    pub fn secs(&self) -> u32 {
        u32::try_from(self.0.load(Ordering::Relaxed) / 1000).unwrap_or(u32::MAX)
    }

    /// How long a connect to `machine` may take: its own valid value, else the app-wide one.
    #[must_use]
    pub fn for_machine(&self, machine: &Machine) -> Duration {
        match machine.connect_timeout_secs {
            Some(secs) if Self::valid(secs) => Duration::from_secs(secs.into()),
            _ => Duration::from_millis(self.0.load(Ordering::Relaxed)),
        }
    }
}

/// Unanswered keepalives after which a connection is given up.
pub const KEEPALIVE_MAX: usize = 3;

impl Default for Timing {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(DEFAULT_SECONDS.into()),
            confirm: Duration::from_secs(120),
            sign_in: Duration::from_mins(10),
            sign_in_grace: Duration::from_secs(1),
            keepalive: Duration::from_secs(15),
        }
    }
}

/// ssh through russh, with the app's keys and pins.
pub struct RusshTransport {
    vault: Arc<dyn KeyVault>,
    hosts: Arc<dyn HostKeyStore>,
    sink: Arc<dyn EventSink>,
    challenges: Arc<Challenges>,
    timing: Timing,
    connect_timeout: ConnectTimeout,
}

impl RusshTransport {
    /// A transport loading keys from `vault`, pins from `hosts`, and telling `sink` about host keys.
    #[must_use]
    pub fn new(vault: Arc<dyn KeyVault>, hosts: Arc<dyn HostKeyStore>, sink: Arc<dyn EventSink>) -> Self {
        Self::with_timing(vault, hosts, sink, Timing::default())
    }

    /// [`RusshTransport::new`] with other waits.
    #[must_use]
    pub fn with_timing(
        vault: Arc<dyn KeyVault>,
        hosts: Arc<dyn HostKeyStore>,
        sink: Arc<dyn EventSink>,
        timing: Timing,
    ) -> Self {
        Self {
            vault,
            hosts,
            sink,
            challenges: Arc::new(Challenges::default()),
            timing,
            connect_timeout: ConnectTimeout::of(timing.connect),
        }
    }

    /// The app-wide connect timeout this transport's connects read.
    #[must_use]
    pub fn connect_timeout(&self) -> ConnectTimeout {
        self.connect_timeout.clone()
    }

    fn config(&self) -> Arc<client::Config> {
        Arc::new(client::Config {
            keepalive_interval: Some(self.timing.keepalive),
            keepalive_max: KEEPALIVE_MAX,
            nodelay: true,
            ..client::Config::default()
        })
    }

    async fn reach(
        &self,
        machine: &Machine,
        key: ::russh::keys::PrivateKey,
        attempt: &Withdraw,
        pairing: Option<PairingCheck>,
    ) -> Result<RusshConnection, TransportError> {
        // One deadline for resolving, connecting, the handshake and authentication, held off while the user is asked
        // about the host key, and replaced by the sign-in's once the machine sends a banner with a link.
        let deadline = Arc::new(Deadline::new(self.connect_timeout.for_machine(machine)));
        let refusal = Arc::new(Mutex::new(None));
        let (sign_in, asked) = mpsc::unbounded_channel();
        // Dropped with the client when russh's session ends: the connection's `lost`.
        let (alive, gone) = watch::channel(());
        let client = Client {
            _alive: alive,
            machine_id: machine.id.clone(),
            token: attempt.token,
            withdrawn: Arc::clone(&attempt.withdrawn),
            pinned: self.hosts.pinned(machine.id.clone()),
            pairing,
            hosts: Arc::clone(&self.hosts),
            sink: Arc::clone(&self.sink),
            challenges: Arc::clone(&self.challenges),
            confirm: self.timing.confirm,
            sign_in_wait: self.timing.sign_in,
            deadline: Arc::clone(&deadline),
            refusal: Arc::clone(&refusal),
            sign_in,
        };
        let work = async {
            let socket = TcpStream::connect((machine.host.as_str(), machine.port))
                .await
                .map_err(|error| {
                    let kind = applog::variant(&error.kind());
                    note!(
                        WARN,
                        tag::SSH,
                        "tcp connect failed",
                        machine = machine.id.as_str(),
                        kind = kind.as_str()
                    );
                    unopened(&error)
                })?;
            // Keystrokes go out at once rather than waiting to fill a segment.
            let _ = socket.set_nodelay(true);
            let mut handle = client::connect_stream(self.config(), socket, client)
                .await
                .map_err(|error| {
                    let kind = applog::variant(&error);
                    note!(
                        WARN,
                        tag::SSH,
                        "handshake failed",
                        machine = machine.id.as_str(),
                        kind = kind.as_str()
                    );
                    refused(&refusal, &error)
                })?;
            authenticate(&mut handle, machine, key).await?;
            Ok::<_, TransportError>(handle)
        };
        let prompt = SignInPrompt {
            sink: self.sink.as_ref(),
            machine_id: &machine.id,
            grace: self.timing.sign_in_grace,
        };
        let handle = tokio::select! {
            reached = work => reached?,
            expired = deadline.passed() => return Err(match expired {
                Expired::Network => timed_out(),
                Expired::SignIn => TransportError::Unreachable(SIGN_IN_UNFINISHED.to_owned()),
            }),
            never = prompt.run(asked) => match never {},
        };
        Ok(RusshConnection {
            learned: std::cell::Cell::default(),
            handle: RefCell::new(Some(Rc::new(handle))),
            closed: Arc::new(AtomicBool::new(false)),
            gone,
        })
    }

    /// The key `key_id` from the vault, for the machine `id`.
    fn vault_key(&self, key_id: &str, id: &str) -> Result<::russh::keys::PrivateKey, String> {
        let bytes = self.vault.load(key_id.to_owned()).map_err(|error| {
            note!(WARN, tag::SSH, "key not available", machine = id, class = error.class());
            error.to_string()
        })?;
        keys::load(&Zeroizing::new(bytes)).map_err(|error| {
            note!(WARN, tag::SSH, "key not usable", machine = id, class = error.class());
            error.to_string()
        })
    }

    /// The guard of one attempt's question about `machine_id`'s host key.
    fn withdraw(&self, machine_id: &str) -> Withdraw {
        Withdraw {
            challenges: Arc::clone(&self.challenges),
            machine_id: machine_id.to_owned(),
            token: self.challenges.token(),
            withdrawn: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Transport for RusshTransport {
    type Connection = RusshConnection;

    async fn connect(&self, machine: &Machine) -> Result<RusshConnection, TransportError> {
        let id = machine.id.as_str();
        let key = self
            .vault_key(&machine.key_id, id)
            .map_err(TransportError::Unreachable)?;
        // Dropped with the connect (a disconnect, an edit), it withdraws the question this connect asked, if any.
        let withdraw = self.withdraw(id);
        let reached = self.reach(machine, key, &withdraw, None).await;
        if let Err(error) = &reached {
            note!(
                WARN,
                tag::SSH,
                "connect failed",
                machine = id,
                class = error.class(),
                why = failure_class(error)
            );
        }
        reached
    }

    fn answer_host_key(&self, machine_id: &str, fingerprint: &str, trust: bool) {
        self.challenges.answer(machine_id, fingerprint, trust);
    }

    async fn log_in(&self, login: &Login) -> Result<LoggedIn<RusshConnection>, LoginError> {
        let id = login.machine_id.as_str();
        let key = match &login.key {
            LoginKey::Vault(key_id) => self.vault_key(key_id, id).map_err(LoginError::NoKey)?,
            LoginKey::Invite(seed) => keys::from_seed(seed.bytes()),
        };
        // no vault key: the record only says where the login goes
        let machine = Machine {
            id: login.machine_id.clone(),
            label: String::new(),
            host: login.host.clone(),
            port: login.port,
            user: login.user.clone(),
            key_id: String::new(),
            connect_timeout_secs: None,
        };
        let withdraw = self.withdraw(id);
        let seen = Arc::new(Mutex::new(PairingSeen::default()));
        let check = PairingCheck {
            login: login.clone(),
            seen: Arc::clone(&seen),
        };
        let reached = self.reach(&machine, key, &withdraw, Some(check)).await;
        let seen = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
        match reached {
            Ok(connection) => Ok(LoggedIn {
                connection,
                host_key: seen.offered,
            }),
            Err(error) => {
                note!(
                    WARN,
                    tag::SSH,
                    "pairing login failed",
                    machine = id,
                    class = error.class(),
                    why = failure_class(&error)
                );
                Err(login_error(error, seen))
            }
        }
    }

    fn authorized_key(&self, key_id: &str) -> Result<String, String> {
        let key = self.vault_key(key_id, "")?;
        keys::authorized_line(&key).map_err(|error| error.to_string())
    }

    fn pinned_host_key(&self, machine_id: &str) -> Option<String> {
        self.hosts.pinned(machine_id.to_owned())
    }

    fn pin_host_key(&self, machine_id: &str, fingerprint: &str) {
        note!(INFO, tag::SSH, "host key of a pairing pinned", machine = machine_id);
        self.hosts.pin(machine_id.to_owned(), fingerprint.to_owned());
    }
}

/// How a pairing's login judges the host key, and what it saw of it.
struct PairingCheck {
    login: Login,
    seen: Arc<Mutex<PairingSeen>>,
}

#[derive(Debug, Clone, Default)]
struct PairingSeen {
    offered: String,
    /// `None` before the machine offered a key.
    verdict: Option<HostKeyVerdict>,
    /// Whether the key passed: known, or listed and then trusted by the user.
    passed: bool,
}

/// What `error` means to a pairing whose host key check saw `seen`.
fn login_error(error: TransportError, seen: PairingSeen) -> LoginError {
    let offered = seen.offered;
    match (seen.verdict, error) {
        (Some(HostKeyVerdict::Changed), _) => LoginError::HostKeyChanged { offered },
        (Some(HostKeyVerdict::NotInCode), _) => LoginError::HostKeyNotInCode { offered },
        (_, TransportError::Refused(reason)) if reason == HOST_KEY_REFUSED => LoginError::HostKeyNotTrusted,
        (_, TransportError::Refused(_)) => LoginError::KeyNotAccepted { host_key: offered },
        (_, TransportError::NoRoute(reason)) => LoginError::NoRoute(reason),
        (_, TransportError::Unreachable(reason))
            if seen.passed && reason != NO_ANSWER && reason != SIGN_IN_UNFINISHED =>
        {
            LoginError::Closed(reason)
        }
        (_, error) => LoginError::Unreachable(error.to_string()),
    }
}

/// The questions about unknown host keys waiting for the app's answer, one per machine.
#[derive(Default)]
struct Challenges {
    pending: Mutex<HashMap<String, Challenge>>,
    next: AtomicU64,
}

struct Challenge {
    /// Which ask this is: a withdrawal removes only its own.
    token: u64,
    fingerprint: String,
    decide: oneshot::Sender<bool>,
}

impl Challenges {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Challenge>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new connect's token: its question is asked and withdrawn under it.
    fn token(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    /// Asks about `fingerprint` for `machine_id` under `token`; the answer arrives on the receiver. `None` when the
    /// connect was dropped already (its session task runs on after it): a question it could never withdraw.
    fn ask(
        &self,
        machine_id: &str,
        token: u64,
        fingerprint: &str,
        withdrawn: &AtomicBool,
    ) -> Option<oneshot::Receiver<bool>> {
        let (decide, decision) = oneshot::channel();
        let challenge = Challenge {
            token,
            fingerprint: fingerprint.to_owned(),
            decide,
        };
        let mut pending = self.lock();
        // Checked under the lock the withdrawal takes, so a question is either never asked or withdrawn.
        if withdrawn.load(Ordering::SeqCst) {
            return None;
        }
        // A question still open for the machine belongs to a connect that was overtaken: dropping it refuses it.
        pending.insert(machine_id.to_owned(), challenge);
        Some(decision)
    }

    fn answer(&self, machine_id: &str, fingerprint: &str, trust: bool) {
        let mut pending = self.lock();
        // An answer about another key (a sheet left open while the machine changed keys) refuses: the user never saw
        // the key on offer.
        let trust = trust
            && pending
                .get(machine_id)
                .is_some_and(|challenge| challenge.fingerprint == fingerprint);
        if let Some(challenge) = pending.remove(machine_id) {
            let _ = challenge.decide.send(trust);
        }
    }

    /// Removes `machine_id`'s question if it is still `token`'s, never a later connect's.
    fn withdraw(&self, machine_id: &str, token: u64) {
        let mut pending = self.lock();
        let ours = pending
            .get(machine_id)
            .is_some_and(|challenge| challenge.token == token);
        if ours {
            pending.remove(machine_id);
        }
    }
}

/// Withdraws the question of the connect it guards when that connect ends or is dropped.
struct Withdraw {
    challenges: Arc<Challenges>,
    machine_id: String,
    token: u64,
    /// Set once the connect is over, so its handshake (which russh runs on in its own task) asks nothing after.
    withdrawn: Arc<AtomicBool>,
}

impl Drop for Withdraw {
    fn drop(&mut self) {
        self.withdrawn.store(true, Ordering::SeqCst);
        self.challenges.withdraw(&self.machine_id, self.token);
    }
}

/// A connect's network deadline, held off while the user is asked about the host key, and held for good once the
/// machine sends a banner with a link to sign in at: the sign-in's own end is the deadline from then.
struct Deadline {
    at: Mutex<Instant>,
    /// Asks under way: the deadline waits for them.
    asking: AtomicUsize,
    /// When the wait for the user to sign in ends, once the machine sent a link to sign in at.
    sign_in: Mutex<Option<Instant>>,
    /// An ask ended, or a sign-in began.
    changed: Notify,
}

/// Which of a connect's deadlines passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expired {
    Network,
    SignIn,
}

impl Deadline {
    fn new(budget: Duration) -> Self {
        Self {
            at: Mutex::new(Instant::now() + budget),
            asking: AtomicUsize::new(0),
            sign_in: Mutex::new(None),
            changed: Notify::new(),
        }
    }

    fn at(&self) -> Instant {
        *self.at.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sign_in_ends(&self) -> Option<Instant> {
        *self.sign_in.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `ask`, moving the deadline out by the time it took.
    async fn hold<T>(&self, ask: impl Future<Output = T>) -> T {
        let _asking = Asking {
            deadline: self,
            since: Instant::now(),
        };
        self.asking.fetch_add(1, Ordering::SeqCst);
        ask.await
    }

    /// The machine sent a link to sign in at: the network deadline no longer counts, and the connect waits up to
    /// `wait` from now. A later ask keeps the first one's end.
    fn hold_for_sign_in(&self, wait: Duration) {
        let mut sign_in = self.sign_in.lock().unwrap_or_else(PoisonError::into_inner);
        if sign_in.is_none() {
            *sign_in = Some(Instant::now() + wait);
            drop(sign_in);
            self.changed.notify_one();
        }
    }

    /// Resolves once the deadline has passed with no ask under way, or the sign-in's wait has.
    async fn passed(&self) -> Expired {
        loop {
            if let Some(end) = self.sign_in_ends() {
                tokio::time::sleep_until(end).await;
                return Expired::SignIn;
            }
            tokio::select! {
                () = tokio::time::sleep_until(self.at()) => {}
                // Looked at again: a sign-in that began, or an ask that moved the deadline out.
                () = self.changed.notified() => continue,
            }
            if self.asking.load(Ordering::SeqCst) > 0 {
                self.changed.notified().await;
            } else if self.at() <= Instant::now() && self.sign_in_ends().is_none() {
                return Expired::Network;
            }
        }
    }
}

/// One ask holding a [`Deadline`] off; ended (answered or dropped), it moves the deadline out.
struct Asking<'a> {
    deadline: &'a Deadline,
    since: Instant,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        *self.deadline.at.lock().unwrap_or_else(PoisonError::into_inner) += self.since.elapsed();
        self.deadline.asking.fetch_sub(1, Ordering::SeqCst);
        self.deadline.changed.notify_one();
    }
}

/// What a machine asked the user to sign in with: its banner, as shown, and the link in it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SignInAsk {
    message: String,
    url: String,
}

/// Tells the app about a connect's sign-in, from the connect itself: once the connect is over, nothing is told.
struct SignInPrompt<'a> {
    sink: &'a dyn EventSink,
    machine_id: &'a str,
    /// How long authentication must stay unanswered after the first banner with a link.
    grace: Duration,
}

impl SignInPrompt<'_> {
    /// Waits for the machine's banners with a link, and raises them once the first has gone unanswered for the
    /// grace; never ends by itself.
    async fn run(self, mut asked: mpsc::UnboundedReceiver<SignInAsk>) -> Infallible {
        if let Some(mut ask) = asked.recv().await {
            tokio::time::sleep(self.grace).await;
            // A banner sent meanwhile has the latest link.
            while let Ok(later) = asked.try_recv() {
                ask = later;
            }
            self.raise(ask);
            while let Some(later) = asked.recv().await {
                self.raise(later);
            }
        }
        // The session ended: the connect's own work says how.
        std::future::pending().await
    }

    fn raise(&self, ask: SignInAsk) {
        self.sink.on_event(MobileEvent::SignInRequested {
            machine_id: self.machine_id.to_owned(),
            message: ask.message,
            url: ask.url,
        });
    }
}

/// A banner's first http(s) link, without the punctuation that ends a sentence around it.
fn banner_link(banner: &str) -> Option<String> {
    let lower = banner.to_ascii_lowercase();
    let start = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| lower.find(scheme))
        .min()?;
    let rest = &banner[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '\'' | '`'))
        .unwrap_or(rest.len());
    let mut link = &rest[..end];
    loop {
        let trimmed = link.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let trimmed = match trimmed.chars().last() {
            Some(')') if !trimmed.contains('(') => &trimmed[..trimmed.len() - 1],
            Some(']') if !trimmed.contains('[') => &trimmed[..trimmed.len() - 1],
            _ => trimmed,
        };
        if trimmed.len() == link.len() {
            break;
        }
        link = trimmed;
    }
    let host = &link[link.find("://")? + 3..];
    host.starts_with(|c: char| c.is_alphanumeric() || c == '[')
        .then(|| link.to_owned())
}

/// A banner as the app shows it: no control characters but line breaks and tabs, and no blank lines around it.
fn banner_text(banner: &str) -> String {
    banner
        .chars()
        .filter(|&c| !c.is_control() || c == '\n' || c == '\t')
        .collect::<String>()
        .trim()
        .to_owned()
}

/// russh's side of one connection: it checks the host key, and lives as long as russh's session does.
struct Client {
    /// Its drop tells the connection's [`Connection::lost`] that the session ended.
    _alive: watch::Sender<()>,
    machine_id: String,
    /// The connect's token, which its question is asked under.
    token: u64,
    /// Set once the connect is over: no question is asked after.
    withdrawn: Arc<AtomicBool>,
    pinned: Option<String>,
    /// Set for a pairing's login, which goes by its code instead of the pin.
    pairing: Option<PairingCheck>,
    hosts: Arc<dyn HostKeyStore>,
    sink: Arc<dyn EventSink>,
    challenges: Arc<Challenges>,
    confirm: Duration,
    /// How long the connect waits for the user to sign in ([`Timing::sign_in`]).
    sign_in_wait: Duration,
    /// The connect's deadline, held off while the user is asked.
    deadline: Arc<Deadline>,
    /// Why the host key was refused, for the connect's error.
    refusal: Arc<Mutex<Option<TransportError>>>,
    /// The machine's asks to sign in, to the connect's [`SignInPrompt`]; nobody takes them once the connect is over.
    sign_in: mpsc::UnboundedSender<SignInAsk>,
}

impl Client {
    fn refuse(&self, refusal: TransportError) -> bool {
        *self.refusal.lock().unwrap_or_else(PoisonError::into_inner) = Some(refusal);
        false
    }

    /// Asks the user about an unknown host key, and pins it once trusted.
    async fn ask(&self, offered: String) -> bool {
        let trusted = self.confirmed(&offered).await;
        if trusted {
            note!(
                INFO,
                tag::SSH,
                "host key trusted and pinned",
                machine = self.machine_id.as_str()
            );
            self.hosts.pin(self.machine_id.clone(), offered);
        }
        trusted
    }

    async fn check_pairing(&self, check: &PairingCheck, offered: String) -> bool {
        let seen = || check.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let verdict = check.login.judge(&offered);
        {
            let mut seen = seen();
            seen.offered.clone_from(&offered);
            seen.verdict = Some(verdict);
        }
        let passed = match verdict {
            HostKeyVerdict::Known => true,
            HostKeyVerdict::Listed => self.confirmed(&offered).await,
            HostKeyVerdict::Changed | HostKeyVerdict::NotInCode => {
                self.refuse(TransportError::Refused(HOST_KEY_CHANGED.to_owned()))
            }
        };
        seen().passed = passed;
        passed
    }

    async fn confirmed(&self, offered: &str) -> bool {
        let Some(decision) = self
            .challenges
            .ask(&self.machine_id, self.token, offered, &self.withdrawn)
        else {
            return self.refuse(TransportError::Unreachable(HOST_KEY_WITHDRAWN.to_owned()));
        };
        self.sink.on_event(MobileEvent::HostKeyUnknown {
            machine_id: self.machine_id.clone(),
            fingerprint: offered.to_owned(),
        });
        let answer = self.deadline.hold(tokio::time::timeout(self.confirm, decision)).await;
        self.challenges.withdraw(&self.machine_id, self.token);
        match answer {
            Ok(Ok(true)) => true,
            Ok(Ok(false)) => self.refuse(TransportError::Refused(HOST_KEY_REFUSED.to_owned())),
            Ok(Err(_)) => self.refuse(TransportError::Unreachable(HOST_KEY_WITHDRAWN.to_owned())),
            Err(_) => self.refuse(TransportError::Unreachable(HOST_KEY_UNCONFIRMED.to_owned())),
        }
    }
}

/// Why a connect failed when its unknown host key was refused.
pub const HOST_KEY_REFUSED: &str = "the host key was not trusted";
/// Why a connect failed when the answer about its host key never came.
pub const HOST_KEY_UNCONFIRMED: &str = "the host key was not confirmed in time";
/// Why a connect failed when its question about the host key was overtaken by another connect.
pub const HOST_KEY_WITHDRAWN: &str = "the host key question was withdrawn";
/// Why a connect failed when the machine offered another key than the pinned one.
pub const HOST_KEY_CHANGED: &str = "the host key changed";
/// Why a connect failed when the machine asked the user to sign in and did not answer within [`Timing::sign_in`].
pub const SIGN_IN_UNFINISHED: &str = "the sign-in was not completed in time";

impl client::Handler for Client {
    type Error = ::russh::Error;

    fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        if let Some(url) = banner_link(banner) {
            self.deadline.hold_for_sign_in(self.sign_in_wait);
            // A connect that is over takes no more asks.
            let _ = self.sign_in.send(SignInAsk {
                message: banner_text(banner),
                url,
            });
        }
        std::future::ready(Ok(()))
    }

    async fn check_server_key(
        &mut self,
        server_public_key: &::russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let offered = fingerprint(server_public_key);
        if let Some(pairing) = &self.pairing {
            return Ok(self.check_pairing(pairing, offered).await);
        }
        let trusted = match self.pinned.clone() {
            Some(pinned) if pinned == offered => {
                note!(
                    INFO,
                    tag::SSH,
                    "host key matches the pinned one",
                    machine = self.machine_id.as_str()
                );
                true
            }
            Some(pinned) => {
                self.sink.on_event(MobileEvent::HostKeyChanged {
                    machine_id: self.machine_id.clone(),
                    pinned,
                    offered,
                });
                self.refuse(TransportError::Refused(HOST_KEY_CHANGED.to_owned()))
            }
            None => self.ask(offered).await,
        };
        Ok(trusted)
    }
}

/// The OpenSSH `SHA256:` fingerprint of a host key, or of a host certificate's key.
fn fingerprint(key: &::russh::keys::PublicKeyOrCertificate) -> String {
    match key {
        ::russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } => key.fingerprint(HashAlg::Sha256).to_string(),
        ::russh::keys::PublicKeyOrCertificate::Certificate(certificate) => {
            certificate.public_key().fingerprint(HashAlg::Sha256).to_string()
        }
    }
}

async fn authenticate(
    handle: &mut Handle<Client>,
    machine: &Machine,
    key: ::russh::keys::PrivateKey,
) -> Result<(), TransportError> {
    let key = Arc::new(key);
    let id = machine.id.as_str();
    note!(
        INFO,
        tag::SSH,
        "authenticating",
        machine = id,
        method = "publickey",
        key = key.algorithm().as_str()
    );
    let hash = if key.algorithm().is_rsa() {
        handle
            .best_supported_rsa_hash()
            .await
            .map_err(|error| TransportError::Unreachable(words(&error).to_owned()))?
            .flatten()
    } else {
        None
    };
    let result = handle
        .authenticate_publickey(machine.user.clone(), PrivateKeyWithHashAlg::new(key, hash))
        .await
        .map_err(|error| TransportError::Unreachable(words(&error).to_owned()))?;
    match result {
        AuthResult::Success => {
            note!(INFO, tag::SSH, "authenticated", machine = id);
            Ok(())
        }
        AuthResult::Failure { partial_success, .. } => {
            note!(
                WARN,
                tag::SSH,
                "the machine did not accept the key",
                machine = id,
                partial = partial_success
            );
            Err(TransportError::Refused(format!(
                "{}@{}{KEY_NOT_ACCEPTED}",
                machine.user, machine.host
            )))
        }
    }
}

/// Which of the connect's own failures `error` is, for the log; `other` for one worded by the system or russh, whose
/// kind its own line gives.
fn failure_class(error: &TransportError) -> &'static str {
    let reason = match error {
        TransportError::Unreachable(reason)
        | TransportError::Refused(reason)
        | TransportError::Rejected(reason)
        | TransportError::Prohibited(reason) => reason,
        TransportError::NoRoute(_) => return "no-route",
        TransportError::Closed => return "closed",
    };
    match reason.as_str() {
        HOST_KEY_REFUSED => "host-key-not-trusted",
        HOST_KEY_UNCONFIRMED => "host-key-not-confirmed",
        HOST_KEY_WITHDRAWN => "host-key-question-withdrawn",
        HOST_KEY_CHANGED => "host-key-changed",
        SIGN_IN_UNFINISHED => "sign-in-unfinished",
        NO_ANSWER => "no-answer-in-time",
        reason if reason.ends_with(KEY_NOT_ACCEPTED) => "key-not-accepted",
        _ => "other",
    }
}

/// The reason of a connect that ran out of time.
const NO_ANSWER: &str = "the machine did not answer in time";
/// How a connect whose key the machine refused ends its reason.
const KEY_NOT_ACCEPTED: &str = " did not accept the key";
const PORT_REFUSED: &str = "the machine refused the connection";
const NO_ROUTE: &str = "no network leads to the machine";
/// Also of a machine on the phone's own network that is off or asleep.
const NOT_ON_NETWORK: &str = "the machine was not found on the network";
const NAME_NOT_FOUND: &str = "the machine's name was not found";
const CLOSED_BY_MACHINE: &str = "the machine closed the connection";
const NO_COMMON_SECURITY: &str = "the machine's ssh server and this app have no security method in common";
const FAILED: &str = "the connection to the machine failed";
/// Why a forward did not open: the options of the phone's key, or the server's own, forbid it.
const FORWARD_PROHIBITED: &str = "the machine does not let this phone open the page's address";
/// Why a forward did not open: nothing answers at the page's address there.
const FORWARD_REFUSED: &str = "nothing answers at the page's address on the machine";
/// The reason of a channel that a live connection did not open.
const NOT_TAKEN: &str = "the machine did not take the request";

fn timed_out() -> TransportError {
    TransportError::Unreachable(NO_ANSWER.to_owned())
}

/// What a user reads of `error`: no code, no address, nothing of the library's or the system's own words.
fn words(error: &::russh::Error) -> &'static str {
    use ::russh::Error;

    match error {
        Error::IO(error) => io_words(error),
        Error::ConnectionTimeout | Error::KeepaliveTimeout | Error::InactivityTimeout | Error::Elapsed(_) => NO_ANSWER,
        Error::Disconnect | Error::HUP | Error::SendError | Error::RecvError => CLOSED_BY_MACHINE,
        Error::NoCommonAlgo { .. } => NO_COMMON_SECURITY,
        _ => FAILED,
    }
}

fn io_words(error: &std::io::Error) -> &'static str {
    use std::io::ErrorKind;

    match error.kind() {
        ErrorKind::ConnectionRefused => PORT_REFUSED,
        ErrorKind::TimedOut => NO_ANSWER,
        ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown => NO_ROUTE,
        ErrorKind::HostUnreachable => NOT_ON_NETWORK,
        ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof => CLOSED_BY_MACHINE,
        // the phone's own side ended it
        ErrorKind::ConnectionAborted => CONNECTION_LOST,
        // the standard library gives a failed lookup no kind of its own
        _ if error.to_string().starts_with("failed to lookup address") => NAME_NOT_FOUND,
        _ => FAILED,
    }
}

/// A connect whose socket did not open.
fn unopened(error: &std::io::Error) -> TransportError {
    use std::io::ErrorKind;

    let words = io_words(error).to_owned();
    match error.kind() {
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => TransportError::NoRoute(words),
        _ => TransportError::Unreachable(words),
    }
}

/// A handshake that failed: the host key's refusal when that is why, else what `error` says.
fn refused(refusal: &Mutex<Option<TransportError>>, error: &::russh::Error) -> TransportError {
    refusal
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .unwrap_or_else(|| TransportError::Unreachable(words(error).to_owned()))
}

/// One machine's ssh connection.
pub struct RusshConnection {
    /// `None` once closed.
    handle: RefCell<Option<Rc<Handle<Client>>>>,
    /// Set by [`Connection::close`], so the channels it ends say so.
    closed: Arc<AtomicBool>,
    /// Closed once russh's session has ended (its [`Client`] dropped).
    gone: watch::Receiver<()>,
    learned: std::cell::Cell<Learned>,
}

impl RusshConnection {
    /// Joins an open channel to one that the core holds, starting with the messages of `early`.
    fn bridge(&self, channel: ::russh::Channel<Msg>, early: VecDeque<ChannelMsg>) -> Channel {
        let (core, peer) = Channel::pair();
        let ChannelPeer {
            output, input, backlog, ..
        } = peer;
        let (read, write) = channel.split();
        let write = Rc::new(write);
        let (closing, closed) = oneshot::channel();
        let ending = Ending {
            closed,
            connection: Arc::clone(&self.closed),
        };
        tokio::task::spawn_local(copy_output(read, early, output.clone(), Rc::clone(&write), ending));
        tokio::task::spawn_local(copy_input(write, input, backlog, output, closing));
        core
    }
}

impl Connection for RusshConnection {
    fn learned(&self) -> Learned {
        self.learned.get()
    }

    fn set_learned(&self, learned: Learned) {
        self.learned.set(learned);
    }

    async fn exec(&self, command: &str, pty: Option<GridSize>) -> Result<Channel, TransportError> {
        let handle = self.handle.borrow().clone().ok_or(TransportError::Closed)?;
        // Opened apart from this future, so a channel confirmed after `exec` is dropped is still closed.
        let (opened, open) = oneshot::channel();
        tokio::task::spawn_local(open_session(handle, opened));
        let mut opening = open.await.map_err(|_| TransportError::Closed)??;
        let mut early = VecDeque::new();
        let channel = opening.0.as_mut().ok_or(TransportError::Closed)?;
        if let Some(size) = pty {
            let (width, height) = pixels(size);
            channel
                .request_pty(true, PTY_TERM, size.cols.into(), size.rows.into(), width, height, &[])
                .await
                .map_err(|_| TransportError::Closed)?;
            replied(channel, &mut early, "the machine refused a pty").await?;
        }
        channel.exec(true, command).await.map_err(|_| TransportError::Closed)?;
        replied(channel, &mut early, "the machine refused to run the command").await?;
        let channel = opening.0.take().ok_or(TransportError::Closed)?;
        Ok(self.bridge(channel, early))
    }

    async fn forward(&self, host: &str, port: u16) -> Result<Channel, TransportError> {
        let handle = self.handle.borrow().clone().ok_or(TransportError::Closed)?;
        let (opened, open) = oneshot::channel();
        tokio::task::spawn_local(open_forward(handle, host.to_owned(), port, opened));
        let mut opening = open.await.map_err(|_| TransportError::Closed)??;
        let channel = opening.0.take().ok_or(TransportError::Closed)?;
        Ok(self.bridge(channel, VecDeque::new()))
    }

    fn close(&self) {
        let Some(handle) = self.handle.borrow_mut().take() else {
            return;
        };
        self.closed.store(true, Ordering::Relaxed);
        // The session ends once it has said goodbye, and every channel with it.
        tokio::task::spawn_local(async move {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        });
    }

    async fn lost(&self) {
        // Nothing is ever sent: the wait ends when the session's client is dropped.
        let _ = self.gone.clone().wait_for(|()| false).await;
    }
}

/// Opens a session channel for `exec`, handing it over as an [`Opening`]: one `exec` no longer waits for is closed.
async fn open_session(handle: Rc<Handle<Client>>, opened: oneshot::Sender<Result<Opening, TransportError>>) {
    let result = handle.channel_open_session().await.map_err(|_| {
        if handle.is_closed() {
            TransportError::Closed
        } else {
            TransportError::Rejected(NOT_TAKEN.to_owned())
        }
    });
    // A failed send drops the `Opening`, which closes the channel.
    let _ = opened.send(result.map(|channel| Opening(Some(channel))));
}

/// [`open_session`] for a forward to `port` of `host`.
async fn open_forward(
    handle: Rc<Handle<Client>>,
    host: String,
    port: u16,
    opened: oneshot::Sender<Result<Opening, TransportError>>,
) {
    let result = handle
        .channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0)
        .await
        .map_err(|error| match error {
            _ if handle.is_closed() => TransportError::Closed,
            ::russh::Error::ChannelOpenFailure(ChannelOpenFailure::AdministrativelyProhibited) => {
                TransportError::Prohibited(FORWARD_PROHIBITED.to_owned())
            }
            _ => TransportError::Rejected(FORWARD_REFUSED.to_owned()),
        });
    let _ = opened.send(result.map(|channel| Opening(Some(channel))));
}

/// A channel being opened: closed on the machine unless it reaches the bridge tasks.
///
/// russh does not close a channel it drops, so a refused pty or command, or an `exec` dropped part-way (before the
/// machine confirms the channel too, through [`open_session`]), would leave it open on the machine and count against
/// its `MaxSessions` until the connection ends.
struct Opening(Option<::russh::Channel<Msg>>);

impl Drop for Opening {
    fn drop(&mut self) {
        let Some(channel) = self.0.take() else {
            return;
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = channel.close().await;
            });
        }
    }
}

/// A pty's size in pixels, as ssh carries it.
fn pixels(size: GridSize) -> (u32, u32) {
    (
        u32::from(size.cols).saturating_mul(size.cell_width),
        u32::from(size.rows).saturating_mul(size.cell_height),
    )
}

/// Waits for the machine's answer to the request just sent, keeping what arrives before it for the reader.
async fn replied(
    channel: &mut ::russh::Channel<Msg>,
    early: &mut VecDeque<ChannelMsg>,
    refusal: &str,
) -> Result<(), TransportError> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => return Err(TransportError::Rejected(refusal.to_owned())),
            Some(ChannelMsg::Close) | None => return Err(TransportError::Closed),
            Some(message) => early.push_back(message),
        }
    }
}

/// What ends a channel besides the machine: the core closing it, or closing its connection.
struct Ending {
    /// Fires when the core closes the channel; dropped unfired when the input side stops without closing it.
    closed: oneshot::Receiver<()>,
    /// Set when the core closes the connection.
    connection: Arc<AtomicBool>,
}

/// The machine's output on its way to the core: what the reader has not taken yet, and how the channel ended.
#[derive(Default)]
struct Pending {
    chunks: VecDeque<ChannelOutput>,
    /// The bytes in `chunks`.
    bytes: usize,
    /// The exit status or signal, which the machine's close turns into the end.
    exit: Option<ChannelEnd>,
    /// Whether the end is in `chunks`: nothing more is taken from the machine.
    ended: bool,
}

impl Pending {
    /// Takes the machine's next message; `None` is its connection gone, closed by the core when `closed`.
    fn take(&mut self, message: Option<ChannelMsg>, closed: bool) {
        match message {
            Some(ChannelMsg::Data { data }) => self.push(ChannelOutput::Data(data.to_vec())),
            Some(ChannelMsg::ExtendedData { data, ext: 1 }) => self.push(ChannelOutput::Stderr(data.to_vec())),
            Some(ChannelMsg::ExitStatus { exit_status }) => {
                self.exit = Some(ChannelEnd::Exit {
                    code: Some(exit_status),
                    signal: None,
                });
            }
            Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                self.exit = Some(ChannelEnd::Exit {
                    code: None,
                    signal: Some(signal(signal_name)),
                });
            }
            Some(ChannelMsg::Close) => {
                let end = self
                    .exit
                    .take()
                    .unwrap_or_else(|| ChannelEnd::Lost(PEER_GONE.to_owned()));
                self.end(end);
            }
            None => {
                let reason = if closed {
                    TransportError::Closed.to_string()
                } else {
                    CONNECTION_LOST.to_owned()
                };
                let end = self.exit.take().unwrap_or(ChannelEnd::Lost(reason));
                self.end(end);
            }
            Some(_) => {}
        }
    }

    fn push(&mut self, chunk: ChannelOutput) {
        self.bytes += size(&chunk);
        self.chunks.push_back(chunk);
    }

    fn end(&mut self, end: ChannelEnd) {
        self.chunks.push_back(ChannelOutput::End(end));
        self.ended = true;
    }

    fn pop(&mut self) -> Option<ChannelOutput> {
        let chunk = self.chunks.pop_front()?;
        self.bytes -= size(&chunk);
        Some(chunk)
    }
}

/// The bytes a chunk of output holds.
fn size(chunk: &ChannelOutput) -> usize {
    match chunk {
        ChannelOutput::Data(bytes) | ChannelOutput::Stderr(bytes) => bytes.len(),
        ChannelOutput::End(_) => 0,
    }
}

/// Copies the machine's output to the core until the channel ends or the core stops reading.
///
/// It takes the machine's messages as they come: russh hands them over from the session's one loop, which waits on a
/// channel that is not read, and with it every other channel of the connection. What the reader has not taken is held
/// here, up to [`OUTPUT_BUDGET`] bytes; past it the channel is closed and ends as [`ChannelEnd::Lost`]
/// ([`OUTPUT_OVERRUN`]).
async fn copy_output(
    mut read: ::russh::ChannelReadHalf,
    early: VecDeque<ChannelMsg>,
    output: mpsc::Sender<ChannelOutput>,
    write: Rc<::russh::ChannelWriteHalf<Msg>>,
    ending: Ending,
) {
    let Ending { mut closed, connection } = ending;
    let mut pending = Pending::default();
    for message in early {
        pending.take(Some(message), false);
    }
    // Whether the core can still close the channel: the input side gone without closing it cannot.
    let mut closable = true;
    while !pending.ended {
        // Delivering first, then the machine's messages, so what is queued wins over the core's close.
        tokio::select! {
            biased;
            permit = output.reserve(), if !pending.chunks.is_empty() => {
                // Nobody reads any more: the core closes the channel through its writer when it means to.
                let Ok(permit) = permit else { return };
                if let Some(chunk) = pending.pop() {
                    permit.send(chunk);
                }
            }
            message = read.wait() => pending.take(message, connection.load(Ordering::Relaxed)),
            signal = &mut closed, if closable => match signal {
                Ok(()) => pending.end(ChannelEnd::Lost(CHANNEL_CLOSED.to_owned())),
                Err(_) => closable = false,
            },
        }
        if !pending.ended && pending.bytes > OUTPUT_BUDGET {
            let _ = write.close().await;
            pending.end(ChannelEnd::Lost(OUTPUT_OVERRUN.to_owned()));
        }
    }
    // Nothing more comes from the machine: russh drops what it would hand a reader that is gone.
    drop(read);
    while let Some(chunk) = pending.pop() {
        if output.send(chunk).await.is_err() {
            return;
        }
    }
}

/// Copies the core's input to the machine until the channel closes or every writer is gone; a channel left with no
/// reader and no writer is closed.
///
/// A write can wait long for ssh's window (a command that stops reading its input), so the core's next inputs are
/// taken while it waits: a close, or the channel's reader and writers all going, cancels it.
async fn copy_input(
    write: Rc<::russh::ChannelWriteHalf<Msg>>,
    mut input: mpsc::UnboundedReceiver<ChannelInput>,
    backlog: Backlog,
    output: mpsc::Sender<ChannelOutput>,
    closing: oneshot::Sender<()>,
) {
    let mut queued = VecDeque::new();
    let mut writers = true;
    loop {
        let next = match queued.pop_front() {
            Some(next) => next,
            None if writers => match input.recv().await {
                Some(next) => next,
                None => break,
            },
            None => break,
        };
        let step = Step {
            write: &write,
            backlog: &backlog,
            input: &mut input,
            output: &output,
            queued: &mut queued,
            writers: &mut writers,
        };
        match step.run(next).await {
            Sent::Done => {}
            // The channel or its connection is gone; the output side tells the reader how it ended.
            Sent::Failed => return,
            Sent::Close => return close(&write, closing).await,
        }
    }
    // Every writer is gone: the reader still gets what comes, and the channel is closed once it is gone too.
    output.closed().await;
    close(&write, closing).await;
}

/// How one input fared.
enum Sent {
    Done,
    Failed,
    /// The core closed the channel, or left it with no reader and no writer.
    Close,
}

/// One input on its way to the machine, and what the core sends meanwhile.
struct Step<'a> {
    write: &'a ::russh::ChannelWriteHalf<Msg>,
    /// The writers' bytes not yet sent: the one on its way counts until ssh has taken it.
    backlog: &'a Backlog,
    input: &'a mut mpsc::UnboundedReceiver<ChannelInput>,
    output: &'a mpsc::Sender<ChannelOutput>,
    /// Inputs taken while a write waits, sent after it.
    queued: &'a mut VecDeque<ChannelInput>,
    /// Whether any writer is left.
    writers: &'a mut bool,
}

impl Step<'_> {
    async fn run(self, next: ChannelInput) -> Sent {
        let bytes = match &next {
            ChannelInput::Data(data) => data.len(),
            _ => 0,
        };
        let sending = match next {
            ChannelInput::Close => return Sent::Close,
            other => send(self.write, other),
        };
        tokio::pin!(sending);
        loop {
            tokio::select! {
                biased;
                sent = &mut sending => {
                    self.backlog.sent(bytes);
                    return if sent.is_ok() { Sent::Done } else { Sent::Failed };
                }
                more = self.input.recv(), if *self.writers => match more {
                    Some(ChannelInput::Close) => return Sent::Close,
                    Some(other) => self.queued.push_back(other),
                    None => *self.writers = false,
                },
                () = self.output.closed(), if !*self.writers => return Sent::Close,
            }
        }
    }
}

/// Sends one input other than a close.
async fn send(write: &::russh::ChannelWriteHalf<Msg>, input: ChannelInput) -> Result<(), ::russh::Error> {
    match input {
        ChannelInput::Data(bytes) => write.data_bytes(bytes).await,
        ChannelInput::Resize(size) => {
            let (width, height) = pixels(size);
            write
                .window_change(size.cols.into(), size.rows.into(), width, height)
                .await
        }
        ChannelInput::Eof => write.eof().await,
        ChannelInput::Close => write.close().await,
    }
}

/// Closes the channel and tells the output side the core closed it.
async fn close(write: &::russh::ChannelWriteHalf<Msg>, closing: oneshot::Sender<()>) {
    let _ = write.close().await;
    let _ = closing.send(());
}

/// A signal's name as `StreamFeed::exited` takes it (`TERM`, `KILL`, …).
fn signal(signal: Sig) -> String {
    match signal {
        Sig::Custom(name) => name,
        named => format!("{named:?}"),
    }
}
