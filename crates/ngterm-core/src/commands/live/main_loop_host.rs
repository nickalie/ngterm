//! The installed session host as the core keeps it: a listing on the main loop, while a restart waits to reply, takes
//! no longer than that reply has left, so a listing that a stalled session server does not answer cannot hold the reply
//! past its wait. A listing on another thread holds no reply and keeps the host's own timeout. So does each other call
//! (a screen, typed input, a kill), on the main loop too.
//!
//! A command that waited for a listing off the main loop ([`super::listing`]) gets that one here, and a kill tells the
//! listing that runs which live sessions ended. No listing shows a daemon whose removed pane's kill still runs
//! ([`super::endings`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use ngterm_host::{HostError, KillOutcome, LiveScreen, LiveSessionRecord, ProcessRecord, SessionHost};

use super::clock::Clock;
use super::endings::Endings;
use super::listing::{Listed, Listings};

/// The longest one main-loop listing holds a restart's reply: the session client's own call timeout.
pub(super) const LISTING: Duration = Duration::from_secs(3);

/// Each restart in flight, by pane token, with the time its reply is due once its new terminal is requested.
pub(crate) type Restarting = Arc<Mutex<HashMap<String, Option<Instant>>>>;

pub(super) struct MainLoopHost {
    inner: Arc<dyn SessionHost>,
    restarting: Restarting,
    listings: Arc<Listings>,
    endings: Endings,
    clock: Clock,
    main_loop: ThreadId,
}

impl MainLoopHost {
    /// Wraps `inner` for the core on the calling thread, the main loop.
    pub(super) fn new(
        inner: Arc<dyn SessionHost>,
        restarting: Restarting,
        listings: Arc<Listings>,
        endings: Endings,
        clock: Clock,
    ) -> Self {
        Self {
            inner,
            restarting,
            listings,
            endings,
            clock,
            main_loop: thread::current().id(),
        }
    }

    /// How long a listing may take now: `None` for the host's own timeout, `Some(ZERO)` when a reply is due already.
    fn bound(&self) -> Option<Duration> {
        if thread::current().id() != self.main_loop {
            return None;
        }
        let due = self
            .restarting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .flatten()
            .min()
            .copied()?;
        Some(due.saturating_duration_since(self.clock.now()).min(LISTING))
    }

    /// The listing a main-loop caller gets without a call to the server ([`Listings::answer`]).
    fn answered(&self, bounded: bool) -> Option<Listed> {
        (thread::current().id() == self.main_loop)
            .then(|| self.listings.answer(bounded))
            .flatten()
            .map(|listed| listed.map(|records| without(records, &self.endings.names())))
    }

    fn list_bounded(&self, timeout: Option<Duration>) -> Result<Vec<LiveSessionRecord>, HostError> {
        // read before and after: a kill can end, or start, during the listing
        let mut ending = self.endings.names();
        let records = match timeout {
            None => self.inner.list(),
            Some(timeout) if timeout.is_zero() => Err(HostError("a restart's reply is due".to_owned())),
            Some(timeout) => self.inner.list_within(timeout),
        }?;
        ending.extend(self.endings.names());
        Ok(without(records, &ending))
    }
}

fn without(mut records: Vec<LiveSessionRecord>, ending: &HashSet<String>) -> Vec<LiveSessionRecord> {
    records.retain(|record| !ending.contains(&record.name));
    records
}

impl SessionHost for MainLoopHost {
    fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    fn list(&self) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.answered(false).unwrap_or_else(|| self.list_bounded(self.bound()))
    }

    fn list_within(&self, timeout: Duration) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.answered(true)
            .unwrap_or_else(|| self.list_bounded(Some(self.bound().map_or(timeout, |bound| bound.min(timeout)))))
    }

    fn kill(&self, name: &str, force: bool) -> KillOutcome {
        let outcome = self.inner.kill(name, force);
        if outcome == KillOutcome::Killed {
            self.listings.note_ended(&[name.to_owned()]);
        }
        outcome
    }

    fn screen(&self, name: &str, all: bool) -> Result<LiveScreen, HostError> {
        self.inner.screen(name, all)
    }

    fn type_input(&self, name: &str, bytes: &[u8]) -> Result<(), HostError> {
        self.inner.type_input(name, bytes)
    }

    fn kill_batch(&self, names: &[String]) -> bool {
        let ended = self.inner.kill_batch(names);
        if ended {
            self.listings.note_ended(names);
        }
        ended
    }

    fn disown(&self, names: &[String]) {
        self.inner.disown(names);
    }

    fn foreground_job(&self, shell: i32) -> Option<Vec<ProcessRecord>> {
        self.inner.foreground_job(shell)
    }

    fn job_running(&self, job: &[ProcessRecord]) -> bool {
        self.inner.job_running(job)
    }

    fn end_job(&self, job: &[ProcessRecord]) {
        self.inner.end_job(job);
    }
}

#[cfg(test)]
mod tests {
    use ngterm_host::fakes::FakeSessionHost;

    use super::*;

    fn wrapped(due: Option<Instant>) -> (Arc<FakeSessionHost>, MainLoopHost) {
        let inner = Arc::new(FakeSessionHost::new());
        inner.set_record("one", Some(1), Some(100), None);
        let restarting = Restarting::default();
        restarting.lock().unwrap().insert("pane".to_owned(), due);
        let host = MainLoopHost::new(
            Arc::clone(&inner) as Arc<dyn SessionHost>,
            restarting,
            Arc::default(),
            Endings::default(),
            Clock::default(),
        );
        (inner, host)
    }

    #[test]
    fn a_listing_with_no_reply_due_keeps_the_host_s_own_timeout() {
        let (inner, host) = wrapped(None);
        assert_eq!(host.list().unwrap().len(), 1);
        assert!(inner.bounded_listings().is_empty());
    }

    #[test]
    fn a_main_loop_listing_takes_no_longer_than_the_reply_has_left() {
        let (inner, host) = wrapped(Some(Instant::now() + Duration::from_secs(1)));
        assert_eq!(host.list().unwrap().len(), 1);
        assert_eq!(host.list_within(Duration::from_millis(10)).unwrap().len(), 1);
        let bounds = inner.bounded_listings();
        assert!(bounds[0] <= Duration::from_secs(1), "{bounds:?}");
        assert_eq!(bounds[1], Duration::from_millis(10));
    }

    #[test]
    fn a_main_loop_listing_never_asks_the_server_once_a_reply_is_due() {
        let (inner, host) = wrapped(Some(Instant::now()));
        assert!(host.list().is_err());
        assert!(host.list_within(Duration::from_secs(1)).is_err());
        assert!(inner.bounded_listings().is_empty());
    }

    #[test]
    fn a_listing_off_the_main_loop_holds_no_reply_and_is_not_bounded() {
        let (inner, host) = wrapped(Some(Instant::now()));
        let listed = thread::scope(|scope| scope.spawn(|| host.list()).join().unwrap());
        assert_eq!(listed.unwrap().len(), 1);
        assert!(inner.bounded_listings().is_empty());
    }

    #[test]
    fn the_host_hears_which_daemons_are_given_up() {
        let (inner, host) = wrapped(None);
        host.disown(&["one".to_owned()]);
        assert_eq!(inner.disowned(), ["one"]);
    }

    #[test]
    fn a_listing_with_a_long_wait_left_takes_at_most_the_client_s_own_timeout() {
        let (inner, host) = wrapped(Some(Instant::now() + Duration::from_secs(60)));
        host.list().unwrap();
        assert_eq!(inner.bounded_listings(), [LISTING]);
    }
}
