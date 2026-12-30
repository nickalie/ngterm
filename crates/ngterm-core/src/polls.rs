//! The limit of a test that waits for another thread or process. It counts polls, not time: a stop of the whole process
//! (SIGSTOP, a suspended machine) must not use it up.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Condvar, MutexGuard, PoisonError};
use std::time::Duration;

/// The polls before a wait fails, [`EACH`] apart: a minute or more. A test clock ticks as often at most: after a stop
/// it can be minutes behind what the core stamped with the real one.
pub(crate) const LIMIT: u32 = 60_000;
pub(crate) const EACH: Duration = Duration::from_millis(1);

pub(crate) struct Polls {
    left: u32,
    missing: &'static str,
}

impl Polls {
    /// The polls of one wait; it fails with `missing`, which says what did not come.
    pub(crate) fn new(missing: &'static str) -> Self {
        Self { left: LIMIT, missing }
    }

    /// Sleeps until the next poll.
    #[track_caller]
    pub(crate) fn again(&mut self) {
        self.count();
        std::thread::sleep(EACH);
    }

    /// [`Polls::again`] that gives `guard` up meanwhile and also ends when `changed` is notified.
    #[track_caller]
    pub(crate) fn wait<'a, T>(&mut self, changed: &Condvar, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
        self.count();
        changed
            .wait_timeout(guard, EACH)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    #[track_caller]
    fn count(&mut self) {
        assert!(self.left > 0, "{}", self.missing);
        self.left -= 1;
    }
}

/// The next message of `channel`; fails with `missing`, which says what did not come.
#[track_caller]
pub(crate) fn recv<T>(channel: &Receiver<T>, missing: &'static str) -> T {
    let mut polls = Polls::new(missing);
    loop {
        match channel.try_recv() {
            Ok(message) => return message,
            Err(TryRecvError::Empty) => polls.again(),
            Err(TryRecvError::Disconnected) => panic!("{missing}: its sender is gone"),
        }
    }
}
