//! The clock that the waits of a restart and of the ends of removed panes count by.

use std::time::Instant;

#[derive(Debug, Clone, Default)]
pub(crate) struct Clock {
    /// Where a test holds the clock.
    #[cfg(test)]
    held: std::sync::Arc<std::sync::Mutex<Option<Instant>>>,
}

impl Clock {
    #[cfg_attr(not(test), expect(clippy::unused_self, reason = "a test holds the clock"))]
    pub(crate) fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(at) = *self.held.lock().unwrap() {
            return at;
        }
        Instant::now()
    }
}

#[cfg(test)]
impl Clock {
    /// Stops the clock: from here on only [`Clock::advance`] moves it, and no stop of the process does.
    pub(crate) fn hold(&self) {
        *self.held.lock().unwrap() = Some(Instant::now());
    }

    /// Moves a clock that is held.
    pub(crate) fn advance(&self, by: std::time::Duration) {
        if let Some(at) = self.held.lock().unwrap().as_mut() {
            *at += by;
        }
    }
}
