//! logind's hints about the app's session. The desktop sets both: `LockedHint` with its lock screen, `IdleHint` after its
//! own time without input.

use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ngterm_host::{ActivitySource, HostActivity};
use zbus::blocking::{Connection, Proxy};
use zbus::proxy::CacheProperties;
use zbus::zvariant::OwnedObjectPath;

use crate::remote::dbus::{self, Endpoint, LOGIND, LOGIND_MANAGER, LOGIND_PATH};

/// logind's interface of a session.
pub const SESSION: &str = "org.freedesktop.login1.Session";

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

/// The hints a thread follows. The machine reads as in use until logind answers, after a read that fails, and again when
/// its bus closes.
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

/// Follows the app's session on the system bus at `system`, and the thread that does it, which ends with the bus.
#[must_use]
pub fn follow(system: Endpoint) -> (Logind, Option<JoinHandle<()>>) {
    let source = Logind::default();
    let followed = source.clone();
    let thread = std::thread::Builder::new()
        .name("ngterm-activity".to_owned())
        .spawn(move || {
            let bus = dbus::connect(&system, "system").filter(|bus| dbus::has_owner(bus, LOGIND));
            let Some(bus) = bus else {
                tracing::info!("activity: no logind; this machine reads as in use");
                return;
            };
            if let Err(error) = follow_session(&bus, &followed) {
                tracing::info!(%error, "activity: logind has no session for the app; this machine reads as in use");
            }
            followed.set(Hints::default());
        });
    match thread {
        Ok(thread) => (source, Some(thread)),
        Err(error) => {
            tracing::error!(%error, "activity: the thread did not start; this machine reads as in use");
            (source, None)
        }
    }
}

fn follow_session(bus: &Connection, source: &Logind) -> zbus::Result<()> {
    let path = session_path(bus)?;
    // subscribed before the first read, so no change falls between the two
    let changes = session_proxy(bus, &path, "org.freedesktop.DBus.Properties")?
        .receive_signal_with_args("PropertiesChanged", &[(0, SESSION)])?;
    let session = session_proxy(bus, &path, SESSION)?;
    source.set(hints(&session)?);
    for _ in changes {
        source.set(hints(&session).unwrap_or_else(|error| {
            tracing::debug!(%error, "activity: unreadable session hints; this machine reads as in use");
            Hints::default()
        }));
    }
    Ok(())
}

/// The app's session: the caller's, or for an app that a user service started the one on the user's display.
fn session_path(bus: &Connection) -> zbus::Result<OwnedObjectPath> {
    let manager = dbus::proxy(bus, LOGIND, LOGIND_PATH, LOGIND_MANAGER)?;
    manager
        .call("GetSession", &("auto",))
        .or_else(|_| manager.call("GetSessionByPID", &(std::process::id(),)))
}

fn session_proxy(bus: &Connection, path: &OwnedObjectPath, interface: &'static str) -> zbus::Result<Proxy<'static>> {
    zbus::blocking::proxy::Builder::new(bus)
        .destination(LOGIND)?
        .path(path.clone())?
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

    #[test]
    fn a_machine_without_a_system_bus_reads_as_in_use() {
        let (source, thread) = follow(Endpoint::Absent);
        thread.unwrap().join().unwrap();
        assert_eq!(source.read(), HostActivity::default());
    }
}
