//! Where the core reads the use of this machine ([`ngterm_host::ActivitySource`]):
//!
//! - **Linux** ([`logind`]): the session's `LockedHint` and `IdleHint`, followed on a thread of their own. Without
//!   logind the machine reads as in use. A dark display is not told: no portable source has it.
//! - **macOS**: the main display's sleep, the lock of the login session and the time since the last input.
//! - **Windows** ([`windows`]): the console display's state, the lock of the session and the time since the last input.
//! - **Elsewhere**: the machine reads as in use.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ngterm_host::{ActivitySource, HostActivity};

#[cfg(target_os = "linux")]
pub mod logind;
#[cfg(windows)]
pub mod windows;

/// How long one reading of the system serves: the core asks at every commit.
const FRESH: Duration = Duration::from_secs(1);

/// A source that asks the system at most one time in [`FRESH`].
#[derive(Debug)]
pub struct Polled {
    ask: fn() -> HostActivity,
    last: Cell<Option<(Instant, HostActivity)>>,
}

impl Polled {
    #[must_use]
    pub fn new(ask: fn() -> HostActivity) -> Self {
        Self {
            ask,
            last: Cell::new(None),
        }
    }

    fn read_at(&self, now: Instant) -> HostActivity {
        if let Some((at, activity)) = self.last.get()
            && now.saturating_duration_since(at) < FRESH
        {
            return activity;
        }
        let activity = (self.ask)();
        self.last.set(Some((now, activity)));
        activity
    }
}

impl ActivitySource for Polled {
    fn read(&self) -> HostActivity {
        self.read_at(Instant::now())
    }
}

/// This platform's source, for the app's life.
#[must_use]
pub fn source() -> Rc<dyn ActivitySource> {
    #[cfg(target_os = "linux")]
    return Rc::new(logind::follow(crate::remote::dbus::Endpoint::Desktop).0);
    #[cfg(target_os = "macos")]
    return Rc::new(Polled::new(crate::macos::activity));
    #[cfg(windows)]
    return Rc::new(windows::source());
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    return Rc::new(Polled::new(HostActivity::default));
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static ASKED: AtomicU64 = AtomicU64::new(0);

    fn ask() -> HostActivity {
        HostActivity {
            idle: Some(Duration::from_secs(ASKED.fetch_add(1, Ordering::SeqCst))),
            ..HostActivity::default()
        }
    }

    #[test]
    fn the_system_is_asked_at_most_one_time_a_second() {
        let source = Polled::new(ask);
        let now = Instant::now();
        let idle = |after| {
            source
                .read_at(now + Duration::from_millis(after))
                .idle
                .unwrap()
                .as_secs()
        };
        assert_eq!(
            [idle(0), idle(999), idle(1000), idle(1500), idle(2000)],
            [0, 0, 1, 1, 2]
        );
    }
}
