//! logind's hints about the app's session. The desktop sets both: `LockedHint` with its lock screen, `IdleHint` after its
//! own time without input.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ngterm_host::{ActivitySource, HostActivity};
use zbus::MatchRule;
use zbus::blocking::fdo::DBusProxy;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type;
use zbus::names::MemberName;
use zbus::proxy::CacheProperties;
use zbus::zvariant::OwnedObjectPath;

use crate::remote::dbus::{self, Endpoint, LOGIND, LOGIND_MANAGER, LOGIND_PATH};

/// logind's interface of a session.
pub const SESSION: &str = "org.freedesktop.login1.Session";

const OWNER_CHANGED: &str = "NameOwnerChanged";
const PROPERTIES_CHANGED: &str = "PropertiesChanged";

/// The wait before the next try, after logind or its bus went away or did not answer.
const RETRY: Duration = Duration::from_secs(10);

/// The session types whose desktop sets `IdleHint`.
const GRAPHICAL: [&str; 3] = ["x11", "wayland", "mir"];

/// The session's hints as logind last told them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Hints {
    locked: bool,
    /// When the session became idle, since the epoch; `None` while it is not.
    idle_since: Option<Duration>,
}

impl Hints {
    fn activity(self, now: Duration) -> HostActivity {
        HostActivity {
            display_asleep: false,
            locked: self.locked,
            idle: self.idle_since.map(|since| now.saturating_sub(since)),
        }
    }
}

/// The hints a thread follows. The machine reads as in use while logind does not answer: before the first read, and from
/// a read that fails or the end of logind or its bus until a later try reads the hints again.
#[derive(Debug, Clone, Default)]
pub struct Logind(Arc<Mutex<Hints>>);

impl Logind {
    fn set(&self, hints: Hints) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = hints;
    }
}

impl ActivitySource for Logind {
    fn read(&self) -> HostActivity {
        let hints = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        hints.activity(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default())
    }
}

/// Follows the app's session on the system bus at `system`, for the app's life.
#[must_use]
pub fn follow(system: Endpoint) -> Logind {
    let source = Logind::default();
    let followed = source.clone();
    let thread = std::thread::Builder::new()
        .name("ngterm-activity".to_owned())
        .spawn(move || keep_following(&system, &followed));
    if let Err(error) = thread {
        tracing::error!(%error, "activity: the thread did not start; this machine reads as in use");
    }
    source
}

fn keep_following(system: &Endpoint, source: &Logind) -> ! {
    let mut told = String::new();
    loop {
        let end = match follow_session(system, source) {
            Ok(()) => "logind or its bus went away".to_owned(),
            Err(error) => error.to_string(),
        };
        source.set(Hints::default());
        // a machine without logind says so one time, not at every try
        if end != told {
            tracing::info!(reason = %end, "activity: no session hints; this machine reads as in use");
            told = end;
        }
        std::thread::sleep(RETRY);
    }
}

/// Follows the session until logind or the bus goes away, or a read fails.
fn follow_session(system: &Endpoint, source: &Logind) -> zbus::Result<()> {
    // zbus stops reading a connection whose signal queue is full, so the calls have a connection of their own
    let (signals, calls) = (dbus::open(system, "system")?, dbus::open(system, "system")?);
    let changes = MessageIterator::from(&signals);
    let bus = DBusProxy::new(&signals)?;
    // subscribed before the first read, so no change falls between the two
    bus.add_match_rule(owner_changes()?)?;
    if !dbus::has_owner(&calls, LOGIND) {
        return Err(zbus::Error::Failure("no logind on the system bus".to_owned()));
    }
    let path = session_path(&calls)?;
    bus.add_match_rule(property_changes(&path)?)?;
    let session = session_proxy(&calls, &path)?;
    source.set(hints(&session)?);
    for change in changes {
        match change?.header().member().map(MemberName::as_str) {
            Some(OWNER_CHANGED) => break,
            Some(PROPERTIES_CHANGED) => source.set(hints(&session)?),
            _ => {}
        }
    }
    Ok(())
}

fn owner_changes() -> zbus::Result<MatchRule<'static>> {
    Ok(MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member(OWNER_CHANGED)?
        .arg(0, LOGIND)?
        .build())
}

fn property_changes(session: &OwnedObjectPath) -> zbus::Result<MatchRule<'_>> {
    Ok(MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(LOGIND)?
        .path(session.as_ref())?
        .interface("org.freedesktop.DBus.Properties")?
        .member(PROPERTIES_CHANGED)?
        .arg(0, SESSION)?
        .build())
}

/// The app's session: the caller's, or for an app that a user service started the one on the user's display.
fn session_path(bus: &Connection) -> zbus::Result<OwnedObjectPath> {
    let manager = dbus::proxy(bus, LOGIND, LOGIND_PATH, LOGIND_MANAGER)?;
    manager
        .call("GetSession", &("auto",))
        .or_else(|_| manager.call("GetSessionByPID", &(std::process::id(),)))
}

fn session_proxy(bus: &Connection, path: &OwnedObjectPath) -> zbus::Result<Proxy<'static>> {
    zbus::blocking::proxy::Builder::new(bus)
        .destination(LOGIND)?
        .path(path.clone())?
        .interface(SESSION)?
        .cache_properties(CacheProperties::No)
        .build()
}

fn hints(session: &Proxy<'_>) -> zbus::Result<Hints> {
    let kind: String = session.get_property("Type")?;
    // for a session of another type (startx from a console), logind reads the tty, which input in X never touches
    let idle = GRAPHICAL.contains(&kind.as_str()) && session.get_property("IdleHint")?;
    let since: u64 = session.get_property("IdleSinceHint")?;
    Ok(Hints {
        locked: session.get_property("LockedHint")?,
        idle_since: idle.then(|| Duration::from_micros(since)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_idle_time_runs_from_the_hint_and_only_while_it_is_set() {
        let now = Duration::from_secs(1_000);
        let idle = Hints {
            locked: false,
            idle_since: Some(Duration::from_secs(880)),
        };
        assert_eq!(idle.activity(now).idle, Some(Duration::from_secs(120)));
        assert_eq!(idle.activity(Duration::from_secs(1)).idle, Some(Duration::ZERO));
        assert_eq!(Hints::default().activity(now), HostActivity::default());
        let locked = Hints {
            locked: true,
            ..Hints::default()
        };
        assert!(locked.activity(now).locked);
    }
}
