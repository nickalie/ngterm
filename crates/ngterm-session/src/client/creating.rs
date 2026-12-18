//! The attaches of this process that may be creating their session now, so that a forced kill of a session also ends one
//! that the server does not hold yet. A pane closed right after it opened is killed while its attach is on the way: the
//! kill finds nothing, and the session that the attach then creates would run with no pane.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

static IN_FLIGHT: Mutex<Vec<InFlight>> = Mutex::new(Vec::new());
static ENDED: Condvar = Condvar::new();
static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq)]
enum State {
    Wanted,
    Killed,
    Ending,
}

struct InFlight {
    id: u64,
    directory: PathBuf,
    name: String,
    state: State,
}

impl InFlight {
    fn is(&self, directory: &Path, name: &str) -> bool {
        self.name == name && self.directory == directory
    }
}

fn in_flight() -> MutexGuard<'static, Vec<InFlight>> {
    IN_FLIGHT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An attach that may create the session `name` of a namespace, until it is dropped.
pub(crate) struct Creating(u64);

impl Creating {
    /// A later attach to the same session takes over its life from the earlier ones. It waits while an earlier one ends
    /// the session, so that it creates a new one and does not attach to the one that is ended.
    pub(crate) fn begin(directory: &Path, name: &str) -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut attaches = in_flight();
        while attaches
            .iter()
            .any(|earlier| earlier.is(directory, name) && earlier.state == State::Ending)
        {
            attaches = ENDED.wait(attaches).unwrap_or_else(PoisonError::into_inner);
        }
        for earlier in attaches.iter_mut().filter(|earlier| earlier.is(directory, name)) {
            earlier.state = State::Wanted;
        }
        attaches.push(InFlight {
            id,
            directory: directory.to_owned(),
            name: name.to_owned(),
            state: State::Wanted,
        });
        Self(id)
    }

    /// Whether the session was killed since this attach began, with no later attach to it. If so, the caller must end
    /// the session before it drops `self`: the later attaches to it wait until then.
    pub(crate) fn ending(&self) -> bool {
        let mut attaches = in_flight();
        let Some(attach) = attaches.iter_mut().find(|attach| attach.id == self.0) else {
            return false;
        };
        if attach.state == State::Killed {
            attach.state = State::Ending;
        }
        attach.state == State::Ending
    }
}

impl Drop for Creating {
    fn drop(&mut self) {
        in_flight().retain(|attach| attach.id != self.0);
        ENDED.notify_all();
    }
}

/// Marks the attaches in flight to the sessions `names` of `directory`: each ends its session once it is answered. Call
/// it before the kill itself. An attach that begins after the kill is not marked.
pub(crate) fn kill(directory: &Path, names: &[String]) {
    for attach in in_flight().iter_mut() {
        if attach.directory == directory && names.contains(&attach.name) && attach.state == State::Wanted {
            attach.state = State::Killed;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_kill_reaches_the_newest_attach_in_flight_to_that_session_only() {
        let (here, there) = (Path::new("/creating/here"), Path::new("/creating/there"));
        let names = ["a".to_owned()];
        let earlier = Creating::begin(here, "a");
        let other_name = Creating::begin(here, "b");
        let other_place = Creating::begin(there, "a");
        kill(here, &names);

        let later = Creating::begin(here, "a");
        assert!(!earlier.ending(), "the later attach wants the session");
        assert!(!later.ending(), "the kill came before it");
        assert!(!other_name.ending() && !other_place.ending());
        kill(here, &names);
        assert!(later.ending());
    }

    #[test]
    fn a_later_attach_waits_until_the_earlier_one_ended_the_session() {
        let place = Path::new("/creating/waits");
        let earlier = Creating::begin(place, "a");
        kill(place, &["a".to_owned()]);
        assert!(earlier.ending());

        let (tell, heard) = mpsc::channel();
        let later = thread::spawn(move || {
            let later = Creating::begin(place, "a");
            tell.send(()).unwrap();
            later.ending()
        });
        assert!(
            heard.recv_timeout(Duration::from_millis(200)).is_err(),
            "the later attach must not begin while the session ends"
        );
        assert!(earlier.ending(), "a later attach that waits takes nothing over");
        drop(earlier);
        heard.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(!later.join().unwrap());
    }
}
