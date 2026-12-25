//! logind's hints about the app's session. The desktop sets both: `LockedHint` with its lock screen, `IdleHint` after its
//! own time without input.

use std::convert::Infallible;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ngterm_host::{ActivitySource, HostActivity};
use zbus::blocking::fdo::DBusProxy;
use zbus::blocking::{Connection, Proxy};
use zbus::names::OwnedUniqueName;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use crate::remote::dbus::{self, Endpoint, LOGIND, LOGIND_MANAGER, LOGIND_PATH};

/// logind's interface of a session.
const SESSION: &str = "org.freedesktop.login1.Session";

/// The time between two reads, and before the next try after a read that failed.
const EVERY: Duration = Duration::from_secs(2);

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

/// The hints that a thread reads. The machine reads as in use before the first read and after a read that failed.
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

/// Reads the hints of the app's session on the system bus at `system`, for the app's life.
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
        let Err(error) = follow_session(system, source);
        source.set(Hints::default());
        // a machine without logind says so one time, not at every try
        let error = error.to_string();
        if error != told {
            tracing::info!(%error, "activity: no session hints; this machine reads as in use");
            told = error;
        }
        std::thread::sleep(EVERY);
    }
}

/// Reads the hints of the session until a read fails.
fn follow_session(system: &Endpoint, source: &Logind) -> zbus::Result<Infallible> {
    let bus = dbus::open(system, "system")?;
    // a call to the owner, not to the name, never starts logind, and fails when that logind ends
    let logind = DBusProxy::new(&bus)?.get_name_owner(LOGIND.try_into()?)?;
    let session = proxy(&bus, &logind, session_path(&bus, &logind)?.into(), SESSION)?;
    loop {
        source.set(hints(&session)?);
        std::thread::sleep(EVERY);
    }
}

/// The app's session: the caller's, or for an app that a user service started the one on the user's display.
fn session_path(bus: &Connection, logind: &OwnedUniqueName) -> zbus::Result<OwnedObjectPath> {
    let manager = proxy(bus, logind, LOGIND_PATH.try_into()?, LOGIND_MANAGER)?;
    manager
        .call("GetSession", &("auto",))
        .or_else(|_| manager.call("GetSessionByPID", &(std::process::id(),)))
}

fn proxy(
    bus: &Connection,
    logind: &OwnedUniqueName,
    path: ObjectPath<'static>,
    interface: &'static str,
) -> zbus::Result<Proxy<'static>> {
    zbus::blocking::proxy::Builder::new(bus)
        .destination(logind.clone())?
        .path(path)?
        .interface(interface)?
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
